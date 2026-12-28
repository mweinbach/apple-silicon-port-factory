// Dynamic Win64 guest tests for verified debug output exports:
// - ntdll.dll: RtlDebugPrintTimes
// - netapi32.dll: NetpDbgPrint, NetpHexDump, NetpDbgDisplayServerInfo
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>

typedef LONG NTSTATUS;
typedef NTSTATUS (WINAPI *fn_RtlDebugPrintTimes)(VOID);
typedef VOID (__cdecl *fn_VarDbgPrint)(LPCSTR, ...);
typedef VOID (WINAPI *fn_NetpHexDump)(const BYTE *, DWORD);
typedef VOID (WINAPI *fn_NetpDbgDisplayServerInfo)(DWORD, LPVOID);
typedef DWORD (WINAPI *fn_NetServerGetInfo)(LPCWSTR, DWORD, BYTE **);
typedef DWORD (WINAPI *fn_NetApiBufferFree)(LPVOID);

typedef struct {
    DWORD sv100_platform_id;
    LPWSTR sv100_name;
} SrvInfo100;

typedef struct {
    DWORD sv101_platform_id;
    LPWSTR sv101_name;
    DWORD sv101_version_major;
    DWORD sv101_version_minor;
    DWORD sv101_type;
    LPWSTR sv101_comment;
} SrvInfo101;

typedef struct {
    DWORD sv502_sessopens;
    DWORD sv502_sessvcs;
    DWORD sv502_opensearch;
    DWORD sv502_sizreqbuf;
    DWORD sv502_initworkitems;
    DWORD sv502_maxworkitems;
    DWORD sv502_rawworkitems;
    DWORD sv502_irpstacksize;
    DWORD sv502_maxrawbuflen;
    DWORD sv502_sessusers;
    DWORD sv502_sessconns;
    DWORD sv502_maxpagedmemoryusage;
    DWORD sv502_maxnonpagedmemoryusage;
    BOOL sv502_enablesoftcompat;
    BOOL sv502_enableforcedlogoff;
    BOOL sv502_timesource;
    BOOL sv502_acceptdownlevelapis;
    BOOL sv502_lmannounce;
} SrvInfo502;

typedef struct {
    SrvInfo502 base;
    LPWSTR sv503_domain;
    DWORD sv503_rest[23];
} SrvInfo503;

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE net = LoadLibraryA("netapi32.dll");
    CHECK(nt && k32 && net);
    CHECK(is_port_builtin(nt) && is_port_builtin(k32) && is_port_builtin(net));

    fn_RtlDebugPrintTimes pRtlDebugPrintTimes =
        (fn_RtlDebugPrintTimes)(void *)GetProcAddress(nt, "RtlDebugPrintTimes");
    fn_VarDbgPrint pNetpDbgPrint =
        (fn_VarDbgPrint)(void *)GetProcAddress(net, "NetpDbgPrint");
    fn_NetpHexDump pNetpHexDump =
        (fn_NetpHexDump)(void *)GetProcAddress(net, "NetpHexDump");
    fn_NetpDbgDisplayServerInfo pNetpDbgDisplayServerInfo =
        (fn_NetpDbgDisplayServerInfo)(void *)GetProcAddress(net, "NetpDbgDisplayServerInfo");
    fn_NetServerGetInfo pNetServerGetInfo =
        (fn_NetServerGetInfo)(void *)GetProcAddress(net, "NetServerGetInfo");
    fn_NetApiBufferFree pNetApiBufferFree =
        (fn_NetApiBufferFree)(void *)GetProcAddress(net, "NetApiBufferFree");
    CHECK(pRtlDebugPrintTimes);
    CHECK(pNetpDbgPrint && pNetpHexDump && pNetpDbgDisplayServerInfo);
    CHECK(pNetServerGetInfo && pNetApiBufferFree);

    const DWORD sentinel_err = 0x13572468UL;
    SetLastError(sentinel_err);

    /* 1. ntdll!RtlDebugPrintTimes: returns STATUS_SUCCESS without trapping or clobbering LastError. */
    CHECK(pRtlDebugPrintTimes() == 0);
    CHECK(pRtlDebugPrintTimes() == 0);
    CHECK(GetLastError() == sentinel_err);

    /* 2. Variadic debug printers: verify >12 Win64 varargs, %n formatter observation, and negative guards. */
    {
        int count = -1;
        pNetpDbgPrint(
            "%x%x%x%x%x%x%x%x%x%x%x%x%x%n",
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, &count);
        CHECK(count == 13);
        CHECK(GetLastError() == sentinel_err);

        count = -1;
        pNetpDbgPrint("%s=%04X%n", "tag", 0xbeef, &count);
        CHECK(count == 8);

        /* Negative: NULL format, unreadable format, unsupported %f, and >512-byte truncation. */
        count = -1;
        pNetpDbgPrint(NULL, &count);
        CHECK(count == -1);
        pNetpDbgPrint((LPCSTR)(uintptr_t)0x1000u, &count);
        CHECK(count == -1);
        pNetpDbgPrint("%f%n", 1.5, &count);
        CHECK(count == -1);

        char long_fmt[520];
        memset(long_fmt, 'x', sizeof(long_fmt));
        long_fmt[515] = '%';
        long_fmt[516] = 'n';
        long_fmt[517] = '\0';
        pNetpDbgPrint(long_fmt, &count);
        CHECK(count == -1);
        CHECK(GetLastError() == sentinel_err);
    }

    /* 3. netapi32!NetpHexDump: unaligned positive payload and negative bounds/pointers. */
    {
        BYTE storage[24];
        memset(storage, 0xCC, sizeof(storage));
        memcpy(storage + 1, "NetpHexDump\x00\x01\x7f\xffXYZ", 18);
        pNetpHexDump(storage + 1, 18);
        CHECK(storage[0] == 0xCC && storage[19] == 0xCC);
        pNetpHexDump(NULL, 16);
        pNetpHexDump(storage + 1, 0);
        pNetpHexDump((const BYTE *)(uintptr_t)0x1000u, 8);
        CHECK(GetLastError() == sentinel_err);
    }

    /* 4. netapi32!NetpDbgDisplayServerInfo: live NetServerGetInfo buffers, unaligned structs, and negative inputs. */
    {
        for (DWORD lvl = 100; lvl <= 102; ++lvl) {
            BYTE *buf = NULL;
            CHECK(pNetServerGetInfo(NULL, lvl, &buf) == 0 && buf != NULL);
            pNetpDbgDisplayServerInfo(lvl, buf);
            CHECK(pNetApiBufferFree(buf) == 0);
            CHECK(GetLastError() == sentinel_err);
        }

        WCHAR name[] = L"GUESTSRV";
        WCHAR domain[] = L"WORKGROUP";
        BYTE raw101[sizeof(SrvInfo101) + 2];
        memset(raw101, 0xA5, sizeof(raw101));
        SrvInfo101 s101;
        memset(&s101, 0, sizeof(s101));
        s101.sv101_platform_id = 500;
        s101.sv101_name = name;
        s101.sv101_version_major = 10;
        s101.sv101_version_minor = 0;
        s101.sv101_type = 0x1001;
        s101.sv101_comment = NULL;
        memcpy(raw101 + 1, &s101, sizeof(s101));
        pNetpDbgDisplayServerInfo(101, raw101 + 1);
        CHECK(raw101[0] == 0xA5 && raw101[sizeof(raw101) - 1] == 0xA5);

        SrvInfo503 s503;
        memset(&s503, 0, sizeof(s503));
        s503.base.sv502_sessopens = 32;
        s503.sv503_domain = domain;
        pNetpDbgDisplayServerInfo(503, &s503);

        /* Negative: NULL info, unreadable info, unsupported level, unreadable nested string. */
        pNetpDbgDisplayServerInfo(100, NULL);
        pNetpDbgDisplayServerInfo(100, (LPVOID)(uintptr_t)0x1000u);
        pNetpDbgDisplayServerInfo(999, &s503);
        SrvInfo100 bad_str = { 500, (LPWSTR)(uintptr_t)0x1000u };
        pNetpDbgDisplayServerInfo(100, &bad_str);
        CHECK(GetLastError() == sentinel_err);
    }

    puts("PASS zero_dbgout");
    return 0;
}
