// Dynamic Win64 guest test for verified guest-local snmpapi.dll retail export:
//   SnmpSvcAddrToSocket (retail ord #2, RVA 0x21d0)
//
// Exercises IPX (12-hex and 8-hex.12-hex), broadcast 255.255.255.255, IPv4,
// IPv6 (plain, IPv4-mapped, and numeric %scope_id), guest-local localhost,
// odd-byte unaligned input/output buffers with guard sentinels, negative inputs
// preserving output and LastError, PAGE_READONLY and [RW | NOACCESS] boundary
// enforcement (13/14/16/28B), and distinct resolution of the 8 withheld legacy
// NT4 snmpapi.dll Wine 12 stub exports.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

typedef BOOL (WINAPI *fn_SnmpSvcAddrToSocket)(LPCSTR, BYTE *);

static int all_byte(const BYTE *buf, size_t len, BYTE val) {
    for (size_t i = 0; i < len; i++) {
        if (buf[i] != val) return 0;
    }
    return 1;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE snmp = LoadLibraryW(L"snmpapi.dll");
    CHECK(k32 != NULL && snmp != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(snmp));

    GET(snmp, fn_SnmpSvcAddrToSocket, SnmpSvcAddrToSocket);

    /* Withheld legacy NT4 internal service exports remain distinct non-NULL thunks. */
    const char *withheld[] = {
        "SnmpSvcDecodeMessage",
        "SnmpSvcEncodeMessage",
        "SnmpSvcGenerateAuthFailTrap",
        "SnmpSvcGenerateColdStartTrap",
        "SnmpSvcGenerateLinkDownTrap",
        "SnmpSvcGenerateLinkUpTrap",
        "SnmpSvcGenerateWarmStartTrap",
        "SnmpSvcReleaseMessage",
    };
    for (size_t i = 0; i < sizeof(withheld) / sizeof(withheld[0]); i++) {
        FARPROC fp = GetProcAddress(snmp, withheld[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pSnmpSvcAddrToSocket);
    }

    BYTE in_raw[80];
    BYTE out_raw[40];

    /* 1. IPX 12-hex address (unaligned input + unaligned output, guard bytes intact). */
    {
        static const char ipx12[] = "aAbBcCdDeEfF";
        static const BYTE expect[14] = {
            0x06, 0x00,                         /* AF_IPX */
            0x00, 0x00, 0x00, 0x00,             /* sa_netnum */
            0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, /* sa_nodenum */
            0x90, 0x10                          /* htons(0x9010) */
        };
        memset(in_raw, 0x77, sizeof(in_raw));
        memcpy(in_raw + 1, ipx12, sizeof(ipx12));
        memset(out_raw, 0xA5, sizeof(out_raw));

        CHECK(pSnmpSvcAddrToSocket((LPCSTR)(const void *)(in_raw + 1), out_raw + 1) == TRUE);
        CHECK(out_raw[0] == 0xA5u);
        CHECK(memcmp(out_raw + 1, expect, sizeof(expect)) == 0);
        CHECK(all_byte(out_raw + 15, sizeof(out_raw) - 15, 0xA5u));
    }

    /* 2. IPX 8-hex.12-hex address (netnum + nodenum). */
    {
        static const char ipx21[] = "01020304.fFeEdDcCbBaA";
        static const BYTE expect[14] = {
            0x06, 0x00,                         /* AF_IPX */
            0x01, 0x02, 0x03, 0x04,             /* sa_netnum */
            0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA, /* sa_nodenum */
            0x90, 0x10                          /* htons(0x9010) */
        };
        memset(in_raw, 0x77, sizeof(in_raw));
        memcpy(in_raw + 3, ipx21, sizeof(ipx21));
        memset(out_raw, 0xA5, sizeof(out_raw));

        CHECK(pSnmpSvcAddrToSocket((LPCSTR)(const void *)(in_raw + 3), out_raw + 3) == TRUE);
        CHECK(all_byte(out_raw, 3, 0xA5u));
        CHECK(memcmp(out_raw + 3, expect, sizeof(expect)) == 0);
        CHECK(all_byte(out_raw + 17, sizeof(out_raw) - 17, 0xA5u));
    }

    /* 3. Broadcast 255.255.255.255 -> 16-byte SOCKADDR_IN. */
    {
        static const char bcast[] = "255.255.255.255";
        static const BYTE expect[16] = {
            0x02, 0x00,       /* AF_INET */
            0x00, 0xA2,       /* htons(162) */
            255, 255, 255, 255,
            0, 0, 0, 0, 0, 0, 0, 0
        };
        memset(in_raw, 0x77, sizeof(in_raw));
        memcpy(in_raw + 1, bcast, sizeof(bcast));
        memset(out_raw, 0xA5, sizeof(out_raw));

        CHECK(pSnmpSvcAddrToSocket((LPCSTR)(const void *)(in_raw + 1), out_raw + 1) == TRUE);
        CHECK(out_raw[0] == 0xA5u);
        CHECK(memcmp(out_raw + 1, expect, sizeof(expect)) == 0);
        CHECK(all_byte(out_raw + 17, sizeof(out_raw) - 17, 0xA5u));
    }

    /* 4. IPv4 dotted-quad literals and guest-local localhost. */
    {
        struct {
            const char *text;
            BYTE octets[4];
        } v4_cases[] = {
            { "127.0.0.1",   { 127, 0, 0, 1 } },
            { "192.0.2.42",  { 192, 0, 2, 42 } },
            { "0.0.0.0",     { 0, 0, 0, 0 } },
            { "localhost",   { 127, 0, 0, 1 } },
            { "LOCALHOST",   { 127, 0, 0, 1 } },
        };
        for (size_t i = 0; i < sizeof(v4_cases) / sizeof(v4_cases[0]); i++) {
            size_t n = strlen(v4_cases[i].text) + 1;
            BYTE expect[16];
            memset(expect, 0, sizeof(expect));
            expect[0] = 0x02; /* AF_INET */
            expect[1] = 0x00;
            expect[2] = 0x00; /* htons(162) */
            expect[3] = 0xA2;
            memcpy(expect + 4, v4_cases[i].octets, 4);

            memset(in_raw, 0x77, sizeof(in_raw));
            memcpy(in_raw + 1, v4_cases[i].text, n);
            memset(out_raw, 0xA5, sizeof(out_raw));

            CHECK(pSnmpSvcAddrToSocket((LPCSTR)(const void *)(in_raw + 1), out_raw + 1) == TRUE);
            CHECK(out_raw[0] == 0xA5u);
            CHECK(memcmp(out_raw + 1, expect, sizeof(expect)) == 0);
            CHECK(all_byte(out_raw + 17, sizeof(out_raw) - 17, 0xA5u));
        }
    }

    /* 5. IPv6 literals: loopback, global, IPv4-mapped, and numeric %scope_id. */
    {
        struct {
            const char *text;
            BYTE addr[16];
            BYTE scope[4];
        } v6_cases[] = {
            {
                "::1",
                { 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1 },
                { 0, 0, 0, 0 }
            },
            {
                "2001:db8::1",
                { 0x20, 0x01, 0x0D, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1 },
                { 0, 0, 0, 0 }
            },
            {
                "::ffff:192.0.2.5",
                { 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 192, 0, 2, 5 },
                { 0, 0, 0, 0 }
            },
            {
                "fe80::1%7",
                { 0xFE, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1 },
                { 0x07, 0x00, 0x00, 0x00 }
            },
        };
        for (size_t i = 0; i < sizeof(v6_cases) / sizeof(v6_cases[0]); i++) {
            size_t n = strlen(v6_cases[i].text) + 1;
            BYTE expect[28];
            memset(expect, 0, sizeof(expect));
            expect[0] = 0x17; /* AF_INET6 (23) */
            expect[1] = 0x00;
            expect[2] = 0x00; /* htons(162) */
            expect[3] = 0xA2;
            memcpy(expect + 8, v6_cases[i].addr, 16);
            memcpy(expect + 24, v6_cases[i].scope, 4);

            memset(in_raw, 0x77, sizeof(in_raw));
            memcpy(in_raw + 1, v6_cases[i].text, n);
            memset(out_raw, 0xA5, sizeof(out_raw));

            CHECK(pSnmpSvcAddrToSocket((LPCSTR)(const void *)(in_raw + 1), out_raw + 1) == TRUE);
            CHECK(out_raw[0] == 0xA5u);
            CHECK(memcmp(out_raw + 1, expect, sizeof(expect)) == 0);
            CHECK(all_byte(out_raw + 29, sizeof(out_raw) - 29, 0xA5u));
        }
    }

    /* 6. Negative and malformed inputs preserve output and LastError. */
    {
        const DWORD sentinel_err = 0x24681357u;
        SetLastError(sentinel_err);
        memset(out_raw, 0x5A, sizeof(out_raw));

        CHECK(pSnmpSvcAddrToSocket(NULL, out_raw) == FALSE);
        CHECK(pSnmpSvcAddrToSocket("127.0.0.1", NULL) == FALSE);
        CHECK(all_byte(out_raw, sizeof(out_raw), 0x5Au));

        const char *bad_inputs[] = {
            "",
            "00112233445",
            "0011223344556",
            "00112233445g",
            "01020304-aabbccddeeff",
            "0102030.aabbccddeeff",
            "256.0.0.1",
            "1.2.3.4.5",
            "255.255.255.255.1",
            "[::1]",
            "fe80::1%",
            "fe80::1%eth0",
            "no-such-host.example.invalid",
        };
        for (size_t i = 0; i < sizeof(bad_inputs) / sizeof(bad_inputs[0]); i++) {
            memset(out_raw, 0x5A, sizeof(out_raw));
            CHECK(pSnmpSvcAddrToSocket(bad_inputs[i], out_raw) == FALSE);
            CHECK(all_byte(out_raw, sizeof(out_raw), 0x5Au));
        }
        CHECK(GetLastError() == sentinel_err);
    }

    /* 7. Page protection & boundary checks (PAGE_READONLY and [RW | NOACCESS]). */
    {
        BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
        CHECK(ro_page != NULL);
        CHECK(pSnmpSvcAddrToSocket("127.0.0.1", ro_page) == FALSE);
        CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

        BYTE *pair = (BYTE *)VirtualAlloc(NULL, 2 * 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        CHECK(pair != NULL);
        BYTE *guard = pair + 4096;
        DWORD old_prot = 0;
        CHECK(VirtualProtect(guard, 4096, PAGE_NOACCESS, &old_prot));

        /* Unreadable input string at PAGE_NOACCESS fails cleanly. */
        CHECK(pSnmpSvcAddrToSocket((LPCSTR)(const void *)guard, pair) == FALSE);

        /* 16 bytes before guard: IPv4 succeeds, IPv6 (28B) fails without clobbering. */
        BYTE *tail16 = guard - 16;
        memset(tail16, 0xC3, 16);
        CHECK(pSnmpSvcAddrToSocket("::1", tail16) == FALSE);
        CHECK(all_byte(tail16, 16, 0xC3u));
        CHECK(pSnmpSvcAddrToSocket("192.0.2.1", tail16) == TRUE);
        CHECK(tail16[0] == 0x02u && tail16[1] == 0x00u && tail16[2] == 0x00u && tail16[3] == 0xA2u);
        CHECK(tail16[4] == 192u && tail16[5] == 0u && tail16[6] == 2u && tail16[7] == 1u);

        /* 14 bytes before guard: IPX succeeds, IPv4 (16B) fails without clobbering. */
        BYTE *tail14 = guard - 14;
        memset(tail14, 0xD4, 14);
        CHECK(pSnmpSvcAddrToSocket("192.0.2.1", tail14) == FALSE);
        CHECK(all_byte(tail14, 14, 0xD4u));
        CHECK(pSnmpSvcAddrToSocket("01020304.aabbccddeeff", tail14) == TRUE);
        CHECK(tail14[0] == 0x06u && tail14[1] == 0x00u && tail14[12] == 0x90u && tail14[13] == 0x10u);

        /* 13 bytes before guard: IPX (14B) fails without clobbering. */
        BYTE *tail13 = guard - 13;
        memset(tail13, 0xE5, 13);
        CHECK(pSnmpSvcAddrToSocket("001122334455", tail13) == FALSE);
        CHECK(all_byte(tail13, 13, 0xE5u));

        CHECK(VirtualFree(pair, 0, MEM_RELEASE));
    }

    CHECK(FreeLibrary(snmp));
    puts("PASS zero_snmpapi_51");
    return 0;
}
