// Dynamic Win64 guest test for netapi32.dll subnet validation:
//   DsValidateSubnetName (Wine 12 unsuffixed alias -> DsValidateSubnetNameW),
//   DsValidateSubnetNameW, DsValidateSubnetNameA.
// Also verifies withheld AD DC/RPC-only Wine stub exports remain distinct
// unresolved stub thunks without invoking them:
//   DsAddressToSiteNames, DsAddressToSiteNamesEx, DsGetDcSiteCoverage.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define SITE124_PAGE_STRIDE 0x4000u

typedef DWORD (WINAPI *fn_DsValidateSubnetNameW)(LPCWSTR);
typedef DWORD (WINAPI *fn_DsValidateSubnetNameA)(LPCSTR);

#define GET_NET(type, var, sym) \
    type var = (type)(void *)GetProcAddress(net, #sym); \
    CHECK(var != NULL)

typedef struct {
    fn_DsValidateSubnetNameW pUnsuffixed;
    fn_DsValidateSubnetNameW pWide;
    fn_DsValidateSubnetNameA pAnsi;
    DWORD tid;
    int ok;
} WORKER_CTX;

static DWORD WINAPI site124_worker(LPVOID param) {
    WORKER_CTX *ctx = (WORKER_CTX *)param;
    for (DWORD i = 0; i < 64u; i++) {
        SetLastError(0x12400u + ctx->tid);
        if (((ctx->tid + i) & 1u) == 0u) {
            if (ctx->pUnsuffixed(L"10.0.0.0/8") != ERROR_SUCCESS) return 1;
            if (ctx->pWide(L"2001:DB8::/32") != ERROR_SUCCESS) return 2;
            if (ctx->pAnsi("192.168.1.128/25") != ERROR_SUCCESS) return 3;
            if (ctx->pUnsuffixed(L"255.0.0.0/8") != ERROR_INVALID_NAME) return 4;
        } else {
            if (ctx->pUnsuffixed(L"::/64") != ERROR_SUCCESS) return 5;
            if (ctx->pWide(L"::ffff:192.0.2.0/120") != ERROR_SUCCESS) return 6;
            if (ctx->pAnsi("2001:db8:8000::/33") != ERROR_SUCCESS) return 7;
            if (ctx->pAnsi("2001:db8::1/64") != ERROR_INVALID_NAME) return 8;
        }
        if (GetLastError() != (0x12400u + ctx->tid)) return 9;
    }
    ctx->ok = 1;
    return 0;
}

static void check_ascii_to_wide(const char *src, WCHAR *dst, size_t cap) {
    size_t i = 0;
    while (src[i] != '\0' && i + 1 < cap) {
        dst[i] = (WCHAR)(unsigned char)src[i];
        i++;
    }
    dst[i] = 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE net = LoadLibraryW(L"netapi32.dll");
    CHECK(k32 != NULL && net != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(net));

    GET_NET(fn_DsValidateSubnetNameW, pUnsuffixed, DsValidateSubnetName);
    CHECK(pUnsuffixed(L"192.0.2.0/24") == ERROR_SUCCESS);
    GET_NET(fn_DsValidateSubnetNameW, pWide, DsValidateSubnetNameW);
    GET_NET(fn_DsValidateSubnetNameA, pAnsi, DsValidateSubnetNameA);

    // Withheld DC/AD-only MS-NRPC exports remain distinct unresolved stub
    // thunks and are never invoked (no genuine positive path on a standalone
    // workstation without network RPC or manufactured AD data).
    FARPROC pAddrToSite = GetProcAddress(net, "DsAddressToSiteNames");
    FARPROC pAddrToSiteEx = GetProcAddress(net, "DsAddressToSiteNamesEx");
    FARPROC pDcSiteCov = GetProcAddress(net, "DsGetDcSiteCoverage");
    CHECK(pAddrToSite != NULL && pAddrToSiteEx != NULL && pDcSiteCov != NULL);
    CHECK((void *)pAddrToSite != (void *)pUnsuffixed && (void *)pAddrToSite != (void *)pWide && (void *)pAddrToSite != (void *)pAnsi);
    CHECK((void *)pAddrToSiteEx != (void *)pUnsuffixed && (void *)pAddrToSiteEx != (void *)pWide && (void *)pAddrToSiteEx != (void *)pAnsi);
    CHECK((void *)pDcSiteCov != (void *)pUnsuffixed && (void *)pDcSiteCov != (void *)pWide && (void *)pDcSiteCov != (void *)pAnsi);

    // ------------------------------------------------------------------
    // 1. Valid IPv4 and IPv6 subnets (matching retail logoncli.dll)
    // ------------------------------------------------------------------
    static const char *const k_valid[] = {
        "64.0.0.0/2",
        "128.0.0.0/2",
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "192.168.1.0/24",
        "192.168.1.128/25",
        "192.168.1.252/30",
        "192.168.1.254/31",
        "192.168.1.1/32",
        "0.0.0.1/32",
        "255.255.255.254/32",
        "2001:db8::/32",
        "2001:DB8::/32",
        "2001:Db8:AbCd:12::/64",
        "2001:db8:8000::/33",
        "2001:db8::1/128",
        "fe80::/10",
        "fc00::/7",
        "8000::/1",
        "::/1",
        "::/64",
        "::/128",
        "ffff::/16",
        "::ffff:192.0.2.0/120",
        "2001:db8:0:1:2:3:4:5/128",
        "2001:db8:0:1:2:3:4:0/112",
    };

    SetLastError(0x1240ABCDu);
    for (size_t i = 0; i < sizeof(k_valid) / sizeof(k_valid[0]); i++) {
        WCHAR wbuf[160];
        check_ascii_to_wide(k_valid[i], wbuf, 160);
        CHECK(pUnsuffixed(wbuf) == ERROR_SUCCESS);
        CHECK(pWide(wbuf) == ERROR_SUCCESS);
        CHECK(pAnsi(k_valid[i]) == ERROR_SUCCESS);
    }
    CHECK(GetLastError() == 0x1240ABCDu);

    // ------------------------------------------------------------------
    // 2. Invalid subnets (canonicality, masks, all-zero/all-one, bounds)
    // ------------------------------------------------------------------
    static const char *const k_invalid[] = {
        "",
        "/",
        "/8",
        "10.0.0.0",
        "10.0.0.0/",
        "10.0.0.0/0",
        "10.0.0.0/33",
        "10.0.0.0/08",
        "10.0.0.0/+8",
        "10.0.0.0/-8",
        "10.0.0.0/ 8",
        "10.0.0.0/8 ",
        "10.0.0.0/8/8",
        "10.0.0.0/8x",
        "010.0.0.0/8",
        "10.0/16",
        "0x0a.0.0.0/8",
        " 10.0.0.0/8",
        "10.0.0.0 /8",
        "256.0.0.0/8",
        "10.0.0.0./8",
        "192.0.2.0:80/24",
        "10.0.0.1/8",
        "192.168.1.1/24",
        "192.168.1.129/25",
        "172.17.0.0/12",
        "1.0.0.0/1",
        "0.0.0.0/1",
        "128.0.0.0/1",
        "0.0.0.0/2",
        "192.0.0.0/2",
        "0.0.0.0/8",
        "255.0.0.0/8",
        "255.255.255.0/24",
        "0.0.0.0/32",
        "255.255.255.255/32",
        "2001:db8::",
        "2001:db8::/",
        "2001:db8::/0",
        "2001:db8::/129",
        "2001:db8::/032",
        "2001:db8::/+32",
        "2001:0db8::/32",
        "2001:db8:0:0:0:0:0:0/32",
        "2001:db8::1:2:3:4:5/128",
        "[2001:db8::]:80/32",
        "fe80::%1/64",
        ":::/32",
        "2001:db8::1/64",
        "2001:db8:1::/32",
        "2001:db8:4000::/33",
        "2001:db8:8000::/32",
        "::1/127",
        "::ffff:192.0.2.1/120",
        "fe80::1/10",
        "fc80::/7",
    };

    SetLastError(0x12405678u);
    CHECK(pUnsuffixed(NULL) == ERROR_INVALID_NAME);
    CHECK(pWide(NULL) == ERROR_INVALID_NAME);
    CHECK(pAnsi(NULL) == ERROR_INVALID_NAME);
    for (size_t i = 0; i < sizeof(k_invalid) / sizeof(k_invalid[0]); i++) {
        WCHAR wbuf[160];
        check_ascii_to_wide(k_invalid[i], wbuf, 160);
        CHECK(pUnsuffixed(wbuf) == ERROR_INVALID_NAME);
        CHECK(pWide(wbuf) == ERROR_INVALID_NAME);
        CHECK(pAnsi(k_invalid[i]) == ERROR_INVALID_NAME);
    }

    // Overlong input (> 137 chars = retail 0x8a - 1)
    char long_a[160];
    WCHAR long_w[160];
    memcpy(long_a, "10.0.0.0/", 9);
    memset(long_a + 9, '8', 140);
    long_a[149] = '\0';
    check_ascii_to_wide(long_a, long_w, 160);
    CHECK(pUnsuffixed(long_w) == ERROR_INVALID_NAME);
    CHECK(pWide(long_w) == ERROR_INVALID_NAME);
    CHECK(pAnsi(long_a) == ERROR_INVALID_NAME);
    CHECK(GetLastError() == 0x12405678u);

    // ------------------------------------------------------------------
    // 3. Unaligned inputs (odd byte offset +1) with canary verification
    // ------------------------------------------------------------------
    {
        static const WCHAR w_sub[] = L"2001:db8::/32";
        BYTE w_odd[64];
        memset(w_odd, 0xA5, sizeof(w_odd));
        memcpy(w_odd + 1, w_sub, sizeof(w_sub));
        CHECK(pUnsuffixed((LPCWSTR)(w_odd + 1)) == ERROR_SUCCESS);
        CHECK(pWide((LPCWSTR)(w_odd + 1)) == ERROR_SUCCESS);
        CHECK(w_odd[0] == 0xA5 && w_odd[1 + sizeof(w_sub)] == 0xA5);

        static const char a_sub[] = "192.168.42.0/24";
        BYTE a_odd[48];
        memset(a_odd, 0x5A, sizeof(a_odd));
        memcpy(a_odd + 1, a_sub, sizeof(a_sub));
        CHECK(pAnsi((LPCSTR)(a_odd + 1)) == ERROR_SUCCESS);
        CHECK(a_odd[0] == 0x5A && a_odd[1 + sizeof(a_sub)] == 0x5A);
    }

    // ------------------------------------------------------------------
    // 4. 0x4000-stride guard pages (NOACCESS, flush-end, straddle, RO)
    // ------------------------------------------------------------------
    {
        BYTE *region = (BYTE *)VirtualAlloc(
            NULL,
            SITE124_PAGE_STRIDE * 2u,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE
        );
        CHECK(region != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(region + SITE124_PAGE_STRIDE, SITE124_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

        SetLastError(0x12409999u);
        // Direct NOACCESS pointer never traps.
        CHECK(pUnsuffixed((LPCWSTR)(region + SITE124_PAGE_STRIDE)) == ERROR_INVALID_NAME);
        CHECK(pWide((LPCWSTR)(region + SITE124_PAGE_STRIDE)) == ERROR_INVALID_NAME);
        CHECK(pAnsi((LPCSTR)(region + SITE124_PAGE_STRIDE)) == ERROR_INVALID_NAME);

        // Terminated UTF-16LE string packed flush against the NOACCESS guard boundary.
        static const WCHAR flush_w[] = L"10.0.0.0/8";
        BYTE *pw = region + SITE124_PAGE_STRIDE - sizeof(flush_w);
        memcpy(pw, flush_w, sizeof(flush_w));
        CHECK(pUnsuffixed((LPCWSTR)pw) == ERROR_SUCCESS);
        CHECK(pWide((LPCWSTR)pw) == ERROR_SUCCESS);

        // Terminated ANSI string packed flush against the NOACCESS guard boundary.
        static const char flush_a[] = "10.0.0.0/8";
        BYTE *pa = region + SITE124_PAGE_STRIDE - sizeof(flush_a);
        memcpy(pa, flush_a, sizeof(flush_a));
        CHECK(pAnsi((LPCSTR)pa) == ERROR_SUCCESS);

        // Unterminated UTF-16LE string straddling into NOACCESS (even & odd aligned).
        size_t unterm_w_bytes = (wcslen(flush_w)) * sizeof(WCHAR);
        BYTE *pw_bad = region + SITE124_PAGE_STRIDE - unterm_w_bytes;
        memcpy(pw_bad, flush_w, unterm_w_bytes);
        CHECK(pUnsuffixed((LPCWSTR)pw_bad) == ERROR_INVALID_NAME);
        CHECK(pWide((LPCWSTR)pw_bad) == ERROR_INVALID_NAME);

        BYTE *pw_odd_bad = region + SITE124_PAGE_STRIDE - unterm_w_bytes + 1u;
        memcpy(pw_odd_bad, flush_w, unterm_w_bytes - 1u);
        CHECK(pUnsuffixed((LPCWSTR)pw_odd_bad) == ERROR_INVALID_NAME);

        // Unterminated ANSI string straddling into NOACCESS.
        size_t unterm_a_bytes = strlen(flush_a);
        BYTE *pa_bad = region + SITE124_PAGE_STRIDE - unterm_a_bytes;
        memcpy(pa_bad, flush_a, unterm_a_bytes);
        CHECK(pAnsi((LPCSTR)pa_bad) == ERROR_INVALID_NAME);

        // Read-only page input succeeds (proves zero mutation of guest input).
        static const WCHAR ro_w[] = L"2001:db8::/32";
        static const char ro_a[] = "172.16.0.0/12";
        memcpy(region, ro_w, sizeof(ro_w));
        memcpy(region + 64, ro_a, sizeof(ro_a));
        CHECK(VirtualProtect(region, SITE124_PAGE_STRIDE, PAGE_READONLY, &old_prot));
        CHECK(pUnsuffixed((LPCWSTR)region) == ERROR_SUCCESS);
        CHECK(pWide((LPCWSTR)region) == ERROR_SUCCESS);
        CHECK(pAnsi((LPCSTR)(region + 64)) == ERROR_SUCCESS);

        CHECK(GetLastError() == 0x12409999u);
        CHECK(VirtualFree(region, 0, MEM_RELEASE));
    }

    // ------------------------------------------------------------------
    // 5. Concurrent multi-thread reentrancy check
    // ------------------------------------------------------------------
    {
        WORKER_CTX ctx[4];
        HANDLE threads[4];
        for (DWORD i = 0; i < 4u; i++) {
            ctx[i].pUnsuffixed = pUnsuffixed;
            ctx[i].pWide = pWide;
            ctx[i].pAnsi = pAnsi;
            ctx[i].tid = i;
            ctx[i].ok = 0;
            threads[i] = CreateThread(NULL, 0, site124_worker, &ctx[i], 0, NULL);
            CHECK(threads[i] != NULL);
        }
        CHECK(WaitForMultipleObjects(4u, threads, TRUE, 30000u) == WAIT_OBJECT_0);
        for (DWORD i = 0; i < 4u; i++) {
            DWORD exit_code = 99u;
            CHECK(GetExitCodeThread(threads[i], &exit_code) && exit_code == 0u);
            CHECK(ctx[i].ok == 1);
            CloseHandle(threads[i]);
        }
    }

    CHECK(FreeLibrary(net));
    puts("PASS zero_site124");
    return 0;
}
