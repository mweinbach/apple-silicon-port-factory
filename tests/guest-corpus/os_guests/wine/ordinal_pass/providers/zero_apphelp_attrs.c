// Dynamic Win64 guest test for apphelp.dll!ShimDbgPrint.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>

typedef BOOL (__cdecl *ShimDbgPrintFn)(DWORD, LPCSTR, LPCSTR, ...);

#define SHIM_ERR  0u
#define SHIM_WARN 1u
#define SHIM_INFO 2u

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE app = LoadLibraryA("apphelp.dll");
    CHECK(k32 != NULL && app != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(app));

    ShimDbgPrintFn pShimDbgPrint =
        (ShimDbgPrintFn)(void *)GetProcAddress(app, "ShimDbgPrint");
    CHECK(pShimDbgPrint != NULL);

    /* Ensure deterministic starting environment. */
    SetEnvironmentVariableW(L"SHIM_DEBUG_LEVEL", NULL);

    const DWORD sentinel_err = 0x24681357UL;
    SetLastError(sentinel_err);

    /* 1. Default threshold (SHIM_ERR = 0): level 0 emits, levels 1/2 are filtered. */
    {
        int count = -1;
        CHECK(pShimDbgPrint(SHIM_ERR, "SdbOpen", "tag=%s:%04X%n", "exe", 0xbeef, &count) == TRUE);
        CHECK(count == 12);
        CHECK(GetLastError() == sentinel_err);

        count = -1;
        CHECK(pShimDbgPrint(SHIM_WARN, "SdbOpen", "warn%n", &count) == FALSE);
        CHECK(count == -1);
        CHECK(pShimDbgPrint(SHIM_INFO, NULL, NULL, &count) == FALSE);
        CHECK(count == -1);
        CHECK(GetLastError() == sentinel_err);
    }

    /* 2. Dynamic guest SHIM_DEBUG_LEVEL filtering (1, 2, 4, invalid fallback). */
    {
        int count = -1;
        CHECK(SetEnvironmentVariableW(L"SHIM_DEBUG_LEVEL", L"1"));
        SetLastError(sentinel_err);
        CHECK(pShimDbgPrint(SHIM_WARN, "SdbQuery", "w=%u%n", 7u, &count) == TRUE);
        CHECK(count == 3);
        count = -1;
        CHECK(pShimDbgPrint(SHIM_INFO, "SdbQuery", "i=%u%n", 8u, &count) == FALSE);
        CHECK(count == -1);

        CHECK(SetEnvironmentVariableW(L"SHIM_DEBUG_LEVEL", L"2"));
        SetLastError(sentinel_err);
        CHECK(pShimDbgPrint(SHIM_INFO, "SdbQuery", "info=%u%n", 99u, &count) == TRUE);
        CHECK(count == 7);
        count = -1;
        CHECK(pShimDbgPrint(4u, "SdbUser", "u%n", &count) == FALSE);
        CHECK(count == -1);

        CHECK(SetEnvironmentVariableW(L"SHIM_DEBUG_LEVEL", L"4"));
        SetLastError(sentinel_err);
        CHECK(pShimDbgPrint(4u, "SdbUser", "usr%n", &count) == TRUE);
        CHECK(count == 3);
        count = -1;
        CHECK(pShimDbgPrint(5u, "SdbUser", "skip%n", &count) == FALSE);
        CHECK(count == -1);

        CHECK(SetEnvironmentVariableW(L"SHIM_DEBUG_LEVEL", L"invalid"));
        SetLastError(sentinel_err);
        CHECK(pShimDbgPrint(SHIM_WARN, "SdbFallback", "no%n", &count) == FALSE);
        CHECK(count == -1);
        CHECK(pShimDbgPrint(SHIM_ERR, "SdbFallback", "ok%n", &count) == TRUE);
        CHECK(count == 2);
        CHECK(GetLastError() == sentinel_err);
    }

    /* 3. Unbounded Win64 varargs (>12 total slots: 3 fixed + 13 hex + %n = 17 args). */
    {
        int count = -1;
        CHECK(pShimDbgPrint(
            SHIM_ERR,
            "VarargCheck",
            "%x%x%x%x%x%x%x%x%x%x%x%x%x%n",
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, &count
        ) == TRUE);
        CHECK(count == 13);
        CHECK(GetLastError() == sentinel_err);
    }

    /* 4. Unaligned FunctionName (with literal % chars), unaligned Format, unaligned %n output. */
    {
        BYTE fn_raw[20];
        BYTE fmt_raw[24];
        BYTE cnt_raw[6];
        memset(fn_raw, 0xAA, sizeof(fn_raw));
        memset(fmt_raw, 0xBB, sizeof(fmt_raw));
        memset(cnt_raw, 0xCC, sizeof(cnt_raw));
        memcpy(fn_raw + 1, "Sdb%s%nFunc", 12);
        memcpy(fmt_raw + 1, "v=%u:%s%n", 10);
        int init = -1;
        memcpy(cnt_raw + 1, &init, sizeof(init));

        CHECK(pShimDbgPrint(
            SHIM_ERR,
            (LPCSTR)(const void *)(fn_raw + 1),
            (LPCSTR)(const void *)(fmt_raw + 1),
            42u,
            "ok",
            (int *)(void *)(cnt_raw + 1)
        ) == TRUE);
        int got = 0;
        memcpy(&got, cnt_raw + 1, sizeof(got));
        CHECK(got == 7);
        CHECK(fn_raw[0] == 0xAA && fn_raw[19] == 0xAA);
        CHECK(fmt_raw[0] == 0xBB && fmt_raw[23] == 0xBB);
        CHECK(cnt_raw[0] == 0xCC && cnt_raw[5] == 0xCC);
        CHECK(GetLastError() == sentinel_err);
    }

    /* 5. NULL FunctionName & negative guards (unreadable pointers, NULL fmt, %f, >512 truncation). */
    {
        int count = -1;
        CHECK(pShimDbgPrint(SHIM_ERR, NULL, "nullfn=%u%n", 5u, &count) == TRUE);
        CHECK(count == 8);

        count = -1;
        CHECK(pShimDbgPrint(SHIM_ERR, (LPCSTR)(uintptr_t)0x1000u, "bad%n", &count) == FALSE);
        CHECK(count == -1);

        CHECK(pShimDbgPrint(SHIM_ERR, "Fn", NULL, &count) == FALSE);
        CHECK(count == -1);

        CHECK(pShimDbgPrint(SHIM_ERR, "Fn", (LPCSTR)(uintptr_t)0x1000u, &count) == FALSE);
        CHECK(count == -1);

        CHECK(pShimDbgPrint(SHIM_ERR, "Fn", "%f%n", 1.5, &count) == FALSE);
        CHECK(count == -1);

        CHECK(pShimDbgPrint(SHIM_ERR, "Fn", "abc%n", (int *)NULL) == FALSE);

        char long_fmt[520];
        memset(long_fmt, 'x', sizeof(long_fmt));
        long_fmt[515] = '%';
        long_fmt[516] = 'n';
        long_fmt[517] = '\0';
        CHECK(pShimDbgPrint(SHIM_ERR, "LongFn", long_fmt, &count) == TRUE);
        CHECK(count == -1);
        CHECK(GetLastError() == sentinel_err);
    }

    SetEnvironmentVariableW(L"SHIM_DEBUG_LEVEL", NULL);
    CHECK(FreeLibrary(app));

    puts("PASS zero_apphelp_attrs");
    return 0;
}
