// Dynamic Win64 guest test for verified guest-local NetpIsRemote export on both
// netutils.dll and netapi32.dll:
//   - Direct static ABI corroborated by Windows 10 x64 netutils.dll RVAs
//     0x23b0..0x2414 and 0x419e..0x42f3 (plus NetpwNameCanonicalize /
//     NetpwNameCompare and MinGW netutils.def / netapi32.def @20):
//     - LocalOrRemote: 0 (ISLOCAL) vs 0xFFFFFFFF (ISREMOTE).
//     - NULL / L"" ComputerName: Flags & 1 canonicalizes to guest computer name
//       (`\\<GetComputerNameW>`); without flag 1, optional CanonicalizedName
//       is left untouched regardless of cch.
//     - Non-empty ComputerName: strips leading `\\`, `//`, `\/`, or `/\` when
//       wcslen > 2, validates/canonicalizes via NetpwNameCanonicalize (case
//       preserved, max 260 validated / 259 canonicalized, ERROR_INVALID_NAME
//       123 on invalid syntax), compares directly against guest computer name
//       (no invented loopback or server aliases), writes LocalOrRemote first,
//       and returns ERROR_INVALID_PARAMETER (87) on insufficient capacity after
//       writing LocalOrRemote.
//     - Exercises odd-byte unaligned buffers, in-place canonicalization,
//       LastError preservation, and PAGE_READONLY / [RW | NOACCESS] boundaries.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#define ISLOCAL_VAL              0u
#define ISREMOTE_VAL             0xFFFFFFFFu
#define NERR_SUCCESS_VAL         0u
#define NAMETYPE_COMPUTER_VAL    4u

typedef DWORD (WINAPI *fn_NetpIsRemote)(LPCWSTR, LPDWORD, LPWSTR, DWORD, DWORD);
typedef DWORD (WINAPI *fn_NetpwNameCanonicalize)(LPCWSTR, LPWSTR, DWORD, DWORD, DWORD);

static int all_byte(const BYTE *buf, size_t len, BYTE val) {
    for (size_t i = 0; i < len; i++) {
        if (buf[i] != val) return 0;
    }
    return 1;
}

static void write_wide_unaligned(BYTE *dst, const WCHAR *src) {
    size_t n = wcslen(src) + 1;
    memcpy(dst, src, n * sizeof(WCHAR));
}

static int wide_unaligned_eq(const BYTE *src, const WCHAR *expected) {
    size_t n = wcslen(expected) + 1;
    return memcmp(src, expected, n * sizeof(WCHAR)) == 0;
}

static DWORD read_u32_unaligned(const BYTE *src) {
    DWORD v = 0;
    memcpy(&v, src, sizeof(v));
    return v;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE netutils = LoadLibraryW(L"netutils.dll");
    HMODULE netapi32 = LoadLibraryW(L"netapi32.dll");
    CHECK(k32 != NULL && netutils != NULL && netapi32 != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(netutils) && is_port_builtin(netapi32));

    GET(netutils, fn_NetpIsRemote, NetpIsRemote);
    GET(netutils, fn_NetpwNameCanonicalize, NetpwNameCanonicalize);
    fn_NetpIsRemote pNetapi32IsRemote =
        (fn_NetpIsRemote)(void *)GetProcAddress(netapi32, "NetpIsRemote");
    CHECK(pNetapi32IsRemote != NULL);
    CHECK((void *)pNetpIsRemote != (void *)pNetpwNameCanonicalize);

    WCHAR local_name[64];
    DWORD local_len = (DWORD)(sizeof(local_name) / sizeof(local_name[0]));
    CHECK(GetComputerNameW(local_name, &local_len) == TRUE);
    CHECK(local_len > 0 && local_len < 60);

    WCHAR local_unc[68];
    local_unc[0] = L'\\';
    local_unc[1] = L'\\';
    wcscpy(local_unc + 2, local_name);
    size_t local_needed = wcslen(local_unc) + 1;

    const DWORD sentinel_err = 0x24681357u;
    SetLastError(sentinel_err);

    /* 1. NULL and empty ComputerName: Flags & 1 requests local canonicalization;
     *    without flag 1, optional CanonicalizedName is left untouched. */
    {
        const WCHAR *empty_inputs[2] = { NULL, L"" };
        const DWORD no_canon_flags[3] = { 0u, 2u, 0x80000000u };
        const DWORD canon_flags[2] = { 1u, 3u };

        for (size_t k = 0; k < 2; k++) {
            const WCHAR *in = empty_inputs[k];

            for (size_t f = 0; f < 3; f++) {
                DWORD flag = 0xDEADBEEFu;
                CHECK(pNetpIsRemote(in, &flag, NULL, 0, no_canon_flags[f]) == NERR_SUCCESS_VAL);
                CHECK(flag == ISLOCAL_VAL);

                flag = 0xDEADBEEFu;
                CHECK(pNetpIsRemote(in, &flag, NULL, 16, no_canon_flags[f]) == NERR_SUCCESS_VAL);
                CHECK(flag == ISLOCAL_VAL);

                WCHAR canon[64];
                memset(canon, 0xA5, sizeof(canon));
                flag = 0xDEADBEEFu;
                CHECK(pNetpIsRemote(in, &flag, canon, 0, no_canon_flags[f]) == NERR_SUCCESS_VAL);
                CHECK(flag == ISLOCAL_VAL);
                CHECK(all_byte((const BYTE *)canon, sizeof(canon), 0xA5u));

                flag = 0x12345678u;
                CHECK(pNetpIsRemote(in, &flag, canon, 64, no_canon_flags[f]) == NERR_SUCCESS_VAL);
                CHECK(flag == ISLOCAL_VAL);
                CHECK(all_byte((const BYTE *)canon, sizeof(canon), 0xA5u));
            }

            for (size_t f = 0; f < 2; f++) {
                DWORD flag = 0xDEADBEEFu;
                CHECK(pNetpIsRemote(in, &flag, NULL, 0, canon_flags[f]) == NERR_SUCCESS_VAL);
                CHECK(flag == ISLOCAL_VAL);

                WCHAR canon[64];
                memset(canon, 0x5A, sizeof(canon));
                flag = 0xDEADBEEFu;
                CHECK(pNetpIsRemote(in, &flag, canon, 0, canon_flags[f]) == ERROR_INVALID_PARAMETER);
                CHECK(flag == ISLOCAL_VAL);
                CHECK(all_byte((const BYTE *)canon, sizeof(canon), 0x5Au));

                flag = 0xDEADBEEFu;
                CHECK(pNetpIsRemote(in, &flag, canon, (DWORD)(local_needed - 1), canon_flags[f]) == ERROR_INVALID_PARAMETER);
                CHECK(flag == ISLOCAL_VAL);
                CHECK(all_byte((const BYTE *)canon, sizeof(canon), 0x5Au));

                flag = 0xDEADBEEFu;
                CHECK(pNetpIsRemote(in, &flag, canon, (DWORD)local_needed, canon_flags[f]) == NERR_SUCCESS_VAL);
                CHECK(flag == ISLOCAL_VAL);
                CHECK(wcscmp(canon, local_unc) == 0);
                CHECK(all_byte((const BYTE *)(canon + local_needed),
                               (64 - local_needed) * sizeof(WCHAR), 0x5Au));
            }
        }
        CHECK(GetLastError() == sentinel_err);
    }

    /* 2. Active guest computer name (bare, lower, mixed, \\, //, \/, /\),
     *    direct comparison (localhost/127.0.0.1 are remote), case via
     *    NetpwNameCanonicalize, unaligned buffers, and in-place aliasing. */
    {
        WCHAR local_lower[64];
        WCHAR local_mixed[64];
        WCHAR local_lower_unc[68];
        WCHAR local_lower_slash[68];
        WCHAR local_mixed_bs_fs[68];
        WCHAR local_mixed_fs_bs[68];
        WCHAR local_mixed_unc[68];

        for (DWORD i = 0; i < local_len; i++) {
            WCHAR c = local_name[i];
            WCHAR lo = (c >= L'A' && c <= L'Z') ? (WCHAR)(c + (L'a' - L'A')) : c;
            WCHAR hi = (c >= L'a' && c <= L'z') ? (WCHAR)(c - (L'a' - L'A')) : c;
            local_lower[i] = lo;
            local_mixed[i] = (i % 2 == 0) ? hi : lo;
        }
        local_lower[local_len] = L'\0';
        local_mixed[local_len] = L'\0';

        local_lower_unc[0] = L'\\';   local_lower_unc[1] = L'\\';   wcscpy(local_lower_unc + 2, local_lower);
        local_lower_slash[0] = L'/';  local_lower_slash[1] = L'/';  wcscpy(local_lower_slash + 2, local_lower);
        local_mixed_bs_fs[0] = L'\\'; local_mixed_bs_fs[1] = L'/';  wcscpy(local_mixed_bs_fs + 2, local_mixed);
        local_mixed_fs_bs[0] = L'/';  local_mixed_fs_bs[1] = L'\\'; wcscpy(local_mixed_fs_bs + 2, local_mixed);
        local_mixed_unc[0] = L'\\';   local_mixed_unc[1] = L'\\';   wcscpy(local_mixed_unc + 2, local_mixed);

        /* Cross-check NetpwNameCanonicalize case preservation for NAMETYPE_COMPUTER. */
        WCHAR direct_canon[260];
        memset(direct_canon, 0, sizeof(direct_canon));
        CHECK(pNetpwNameCanonicalize(local_mixed, direct_canon, (DWORD)sizeof(direct_canon),
                                     NAMETYPE_COMPUTER_VAL, 1u) == NERR_SUCCESS_VAL);
        CHECK(wcscmp(direct_canon, local_mixed) == 0);

        struct {
            const WCHAR *input;
            DWORD expect_flag;
            const WCHAR *expect_canon;
        } cases[] = {
            { local_name,         ISLOCAL_VAL,  local_unc },
            { local_lower,        ISLOCAL_VAL,  local_lower_unc },
            { local_lower_unc,    ISLOCAL_VAL,  local_lower_unc },
            { local_lower_slash,  ISLOCAL_VAL,  local_lower_unc },
            { local_mixed_bs_fs,  ISLOCAL_VAL,  local_mixed_unc },
            { local_mixed_fs_bs,  ISLOCAL_VAL,  local_mixed_unc },
            { L"localhost",       ISREMOTE_VAL, L"\\\\localhost" },
            { L"\\\\LOCALHOST",   ISREMOTE_VAL, L"\\\\LOCALHOST" },
            { L"127.0.0.1",       ISREMOTE_VAL, L"\\\\127.0.0.1" },
            { L"remote.example",  ISREMOTE_VAL, L"\\\\remote.example" },
            { L"\\\\Remote-Host", ISREMOTE_VAL, L"\\\\Remote-Host" },
            { L"//Remote-Host",   ISREMOTE_VAL, L"\\\\Remote-Host" },
            { L"\\/Remote-Host",  ISREMOTE_VAL, L"\\\\Remote-Host" },
            { L"/\\Remote-Host",  ISREMOTE_VAL, L"\\\\Remote-Host" },
            { L"192.0.2.10",      ISREMOTE_VAL, L"\\\\192.0.2.10" },
        };

        BYTE in_raw[160];
        BYTE flag_raw[16];
        BYTE out_raw[160];
        for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); i++) {
            size_t needed = wcslen(cases[i].expect_canon) + 1;
            memset(in_raw, 0x77, sizeof(in_raw));
            memset(flag_raw, 0x5A, sizeof(flag_raw));
            memset(out_raw, 0xA5, sizeof(out_raw));
            write_wide_unaligned(in_raw + 1, cases[i].input);

            /* One WCHAR short -> ERROR_INVALID_PARAMETER (87) AFTER flag written, output untouched. */
            CHECK(pNetpIsRemote(
                (LPCWSTR)(const void *)(in_raw + 1),
                (LPDWORD)(void *)(flag_raw + 1),
                (LPWSTR)(void *)(out_raw + 3),
                (DWORD)(needed - 1),
                0
            ) == ERROR_INVALID_PARAMETER);
            CHECK(flag_raw[0] == 0x5Au);
            CHECK(read_u32_unaligned(flag_raw + 1) == cases[i].expect_flag);
            CHECK(all_byte(flag_raw + 5, sizeof(flag_raw) - 5, 0x5Au));
            CHECK(all_byte(out_raw, sizeof(out_raw), 0xA5u));

            /* Exact capacity with odd-byte unaligned pointers succeeds and keeps guards. */
            memset(flag_raw, 0x5A, sizeof(flag_raw));
            CHECK(pNetpIsRemote(
                (LPCWSTR)(const void *)(in_raw + 1),
                (LPDWORD)(void *)(flag_raw + 1),
                (LPWSTR)(void *)(out_raw + 3),
                (DWORD)needed,
                0
            ) == NERR_SUCCESS_VAL);
            CHECK(flag_raw[0] == 0x5Au);
            CHECK(read_u32_unaligned(flag_raw + 1) == cases[i].expect_flag);
            CHECK(all_byte(flag_raw + 5, sizeof(flag_raw) - 5, 0x5Au));
            CHECK(all_byte(out_raw, 3, 0xA5u));
            CHECK(wide_unaligned_eq(out_raw + 3, cases[i].expect_canon));
            CHECK(all_byte(out_raw + 3 + needed * 2, sizeof(out_raw) - (3 + needed * 2), 0xA5u));
        }

        /* Retail srvcli.dll call pattern: cch = 0x104 (MAX_PATH), Flags = 0, append \IPC$. */
        WCHAR srv_buf[260];
        DWORD srv_flag = 0;
        memset(srv_buf, 0, sizeof(srv_buf));
        CHECK(pNetpIsRemote(L"REMOTE-SRV", &srv_flag, srv_buf, 0x104u, 0) == NERR_SUCCESS_VAL);
        CHECK(srv_flag == ISREMOTE_VAL);
        CHECK(wcscmp(srv_buf, L"\\\\REMOTE-SRV") == 0);
        wcscat(srv_buf, L"\\IPC$");
        CHECK(wcscmp(srv_buf, L"\\\\REMOTE-SRV\\IPC$") == 0);

        /* Non-empty input ignores cch when CanonicalizedName == NULL and accepts non-zero Flags. */
        DWORD nf_flag = 0x11112222u;
        CHECK(pNetpIsRemote(L"//Remote-Box", &nf_flag, NULL, 16u, 1u) == NERR_SUCCESS_VAL);
        CHECK(nf_flag == ISREMOTE_VAL);
        CHECK(pNetpIsRemote(L"/\\Remote-Box", &nf_flag, srv_buf, 0x104u, 0x80000001u) == NERR_SUCCESS_VAL);
        CHECK(nf_flag == ISREMOTE_VAL && wcscmp(srv_buf, L"\\\\Remote-Box") == 0);

        /* In-place canonicalization (`ComputerName == CanonicalizedName`). */
        memset(out_raw, 0xA5, sizeof(out_raw));
        write_wide_unaligned(out_raw + 1, L"inplace-node");
        DWORD ip_flag = 99u;
        CHECK(pNetpIsRemote(
            (LPCWSTR)(const void *)(out_raw + 1),
            &ip_flag,
            (LPWSTR)(void *)(out_raw + 1),
            32u,
            0
        ) == NERR_SUCCESS_VAL);
        CHECK(ip_flag == ISREMOTE_VAL);
        CHECK(out_raw[0] == 0xA5u);
        CHECK(wide_unaligned_eq(out_raw + 1, L"\\\\inplace-node"));

        /* 260-char name is validated and truncated to 259 chars -> `\\` + 259 + NUL (262 WCHARs). */
        WCHAR max_in[264];
        max_in[0] = L'/';
        max_in[1] = L'/';
        for (int i = 0; i < 260; i++) max_in[2 + i] = L'a';
        max_in[262] = L'\0';
        WCHAR max_out[264];
        memset(max_out, 0x3C, sizeof(max_out));
        DWORD max_flag = 0x12345678u;
        CHECK(pNetpIsRemote(max_in, &max_flag, max_out, 261u, 0) == ERROR_INVALID_PARAMETER);
        CHECK(max_flag == ISREMOTE_VAL);
        CHECK(all_byte((const BYTE *)max_out, sizeof(max_out), 0x3Cu));

        max_flag = 0x12345678u;
        CHECK(pNetpIsRemote(max_in, &max_flag, max_out, 262u, 0) == NERR_SUCCESS_VAL);
        CHECK(max_flag == ISREMOTE_VAL);
        CHECK(max_out[0] == L'\\' && max_out[1] == L'\\');
        for (int i = 0; i < 259; i++) CHECK(max_out[2 + i] == L'a');
        CHECK(max_out[261] == L'\0');
        CHECK(max_out[262] == 0x3C3Cu);

        /* Verify netapi32.dll!NetpIsRemote export parity. */
        WCHAR api_buf[64];
        DWORD api_flag = 0xDEADBEEFu;
        CHECK(pNetapi32IsRemote(NULL, &api_flag, api_buf, 64u, 1u) == NERR_SUCCESS_VAL);
        CHECK(api_flag == ISLOCAL_VAL && wcscmp(api_buf, local_unc) == 0);
        CHECK(pNetapi32IsRemote(L"//PeerNode", &api_flag, api_buf, 64u, 0u) == NERR_SUCCESS_VAL);
        CHECK(api_flag == ISREMOTE_VAL && wcscmp(api_buf, L"\\\\PeerNode") == 0);

        CHECK(GetLastError() == sentinel_err);
    }

    /* 3. Negative parameter and malformed name checks preserve outputs and LastError. */
    {
        DWORD flag = 0x42424242u;
        BYTE out_raw[64];
        memset(out_raw, 0x3C, sizeof(out_raw));

        CHECK(pNetpIsRemote(L"remote.example", NULL, (LPWSTR)(void *)out_raw, 32, 0) == ERROR_INVALID_PARAMETER);
        CHECK(all_byte(out_raw, sizeof(out_raw), 0x3Cu));

        WCHAR overlong_bare[264];
        for (int i = 0; i < 261; i++) overlong_bare[i] = L'a';
        overlong_bare[261] = L'\0';

        WCHAR overlong_unc[266];
        overlong_unc[0] = L'\\';
        overlong_unc[1] = L'\\';
        for (int i = 0; i < 261; i++) overlong_unc[2 + i] = L'a';
        overlong_unc[263] = L'\0';

        const WCHAR *bad_names[] = {
            L"\\host",
            L"/host",
            L"\\\\",
            L"//",
            L"\\/",
            L"/\\",
            L"\\\\\\",
            L"///host",
            L".",
            L"\\\\.",
            L"\\\\..",
            L"*",
            L"\\\\*",
            L"\\\\host\\",
            L"\\\\host\\share",
            L"\\\\host/path",
            L"\\\\ host",
            L"\\\\host ",
            L"\\\\bad?host",
            L"\\\\bad:host",
            overlong_bare,
            overlong_unc,
        };
        for (size_t i = 0; i < sizeof(bad_names) / sizeof(bad_names[0]); i++) {
            CHECK(pNetpIsRemote(bad_names[i], &flag, (LPWSTR)(void *)out_raw, 32, 0) == ERROR_INVALID_NAME);
            CHECK(flag == 0x42424242u);
            CHECK(all_byte(out_raw, sizeof(out_raw), 0x3Cu));
        }
        CHECK(GetLastError() == sentinel_err);
    }

    /* 4. Page protection and [RW | NOACCESS] boundary checks. */
    {
        BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
        CHECK(ro_page != NULL);

        DWORD flag = 0x77777777u;
        BYTE out_raw[64];
        memset(out_raw, 0x6E, sizeof(out_raw));

        /* Read-only LocalOrRemote fails without modifying CanonicalizedName. */
        CHECK(pNetpIsRemote(local_name, (LPDWORD)(void *)ro_page, (LPWSTR)(void *)out_raw, 32, 0) == ERROR_NOACCESS);
        CHECK(all_byte(out_raw, sizeof(out_raw), 0x6Eu));

        /* Read-only CanonicalizedName with sufficient cch fails without modifying flag. */
        CHECK(pNetpIsRemote(local_name, &flag, (LPWSTR)(void *)ro_page, 32, 0) == ERROR_NOACCESS);
        CHECK(flag == 0x77777777u);

        /* Insufficient capacity fails with 87 after writing flag, without touching ro_page. */
        CHECK(pNetpIsRemote(L"remote-ro", &flag, (LPWSTR)(void *)ro_page, 0, 0) == ERROR_INVALID_PARAMETER);
        CHECK(flag == ISREMOTE_VAL);

        /* NULL ComputerName without flag 1 leaves ro_page untouched and succeeds. */
        flag = 0x77777777u;
        CHECK(pNetpIsRemote(NULL, &flag, (LPWSTR)(void *)ro_page, 32, 0) == NERR_SUCCESS_VAL);
        CHECK(flag == ISLOCAL_VAL);
        CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

        BYTE *pair = (BYTE *)VirtualAlloc(NULL, 2 * 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pair != NULL);
        BYTE *guard = pair + 4096;
        DWORD old_prot = 0;
        CHECK(VirtualProtect(guard, 4096, PAGE_NOACCESS, &old_prot));

        /* Unreadable ComputerName at guard page or unterminated right up to guard. */
        flag = 0x77777777u;
        CHECK(pNetpIsRemote((LPCWSTR)(const void *)guard, &flag, (LPWSTR)(void *)out_raw, 32, 0) == ERROR_NOACCESS);
        CHECK(flag == 0x77777777u && all_byte(out_raw, sizeof(out_raw), 0x6Eu));

        WCHAR partial[4] = { L'h', L'o', L's', L't' };
        memcpy(guard - 8, partial, 8);
        CHECK(pNetpIsRemote((LPCWSTR)(const void *)(guard - 8), &flag, (LPWSTR)(void *)out_raw, 32, 0) == ERROR_NOACCESS);
        CHECK(flag == 0x77777777u && all_byte(out_raw, sizeof(out_raw), 0x6Eu));

        /* Empty L"" right before guard (2 bytes) succeeds without probing guard. */
        WCHAR empty_nul = L'\0';
        memcpy(guard - 2, &empty_nul, 2);
        CHECK(pNetpIsRemote((LPCWSTR)(const void *)(guard - 2), &flag, (LPWSTR)(void *)out_raw, 32, 0) == NERR_SUCCESS_VAL);
        CHECK(flag == ISLOCAL_VAL && all_byte(out_raw, sizeof(out_raw), 0x6Eu));

        /* LocalOrRemote straddling guard (3 bytes writable) fails without touching CanonicalizedName. */
        memset(guard - 3, 0xC3, 3);
        CHECK(pNetpIsRemote(local_name, (LPDWORD)(void *)(guard - 3), (LPWSTR)(void *)out_raw, 32, 0) == ERROR_NOACCESS);
        CHECK(all_byte(guard - 3, 3, 0xC3u));
        CHECK(all_byte(out_raw, sizeof(out_raw), 0x6Eu));

        /* LocalOrRemote at guard - 4 succeeds for both local and remote names. */
        CHECK(pNetpIsRemote(local_name, (LPDWORD)(void *)(guard - 4), (LPWSTR)(void *)out_raw, 32, 0) == NERR_SUCCESS_VAL);
        CHECK(read_u32_unaligned(guard - 4) == ISLOCAL_VAL);
        CHECK(wide_unaligned_eq(out_raw, local_unc));

        CHECK(pNetpIsRemote(L"localhost", (LPDWORD)(void *)(guard - 4), (LPWSTR)(void *)out_raw, 32, 0) == NERR_SUCCESS_VAL);
        CHECK(read_u32_unaligned(guard - 4) == ISREMOTE_VAL);
        CHECK(wide_unaligned_eq(out_raw, L"\\\\localhost"));

        /* CanonicalizedName for "\\\\abc" needs 6 WCHARs (12 bytes): 10B fails, 12B succeeds. */
        flag = 0x88888888u;
        memset(guard - 10, 0xD4, 10);
        CHECK(pNetpIsRemote(L"abc", &flag, (LPWSTR)(void *)(guard - 10), 16, 0) == ERROR_NOACCESS);
        CHECK(flag == 0x88888888u);
        CHECK(all_byte(guard - 10, 10, 0xD4u));

        CHECK(pNetpIsRemote(L"abc", &flag, (LPWSTR)(void *)(guard - 12), 16, 0) == NERR_SUCCESS_VAL);
        CHECK(flag == ISREMOTE_VAL);
        CHECK(wide_unaligned_eq(guard - 12, L"\\\\abc"));

        CHECK(VirtualFree(pair, 0, MEM_RELEASE));
        CHECK(GetLastError() == sentinel_err);
    }

    CHECK(FreeLibrary(netapi32));
    CHECK(FreeLibrary(netutils));
    puts("PASS zero_names52");
    return 0;
}
