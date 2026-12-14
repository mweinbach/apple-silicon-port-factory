// Dynamic Win64 guest test for verified NetAPI diagnostic assertion export:
// - netapi32.dll: NetpAssertFailed
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>

typedef VOID (WINAPI *fn_NetpAssertFailed)(LPCSTR, LPCSTR, DWORD, LPCSTR);

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE net = LoadLibraryA("netapi32.dll");
    CHECK(k32 && net);
    CHECK(is_port_builtin(k32) && is_port_builtin(net));

    fn_NetpAssertFailed pNetpAssertFailed =
        (fn_NetpAssertFailed)(void *)GetProcAddress(net, "NetpAssertFailed");
    CHECK(pNetpAssertFailed);

    const DWORD sentinel_err = 0x13572468UL;
    SetLastError(sentinel_err);

    /* 1. Positive aligned call with optional message and LastError preservation. */
    pNetpAssertFailed("x != 0", "svc_local_test.c", 17, "guest diagnostic");
    CHECK(GetLastError() == sentinel_err);

    /* 2. Positive unaligned ANSI buffers with canary guards and boundary line numbers. */
    {
        BYTE expr_raw[32];
        BYTE file_raw[32];
        BYTE msg_raw[32];
        const char expr[] = "status == NERR_Success";
        const char file[] = "netlib\\assert.c";
        const char msg[] = "unaligned message";

        memset(expr_raw, 0xA5, sizeof(expr_raw));
        memset(file_raw, 0x5A, sizeof(file_raw));
        memset(msg_raw, 0x3C, sizeof(msg_raw));
        memcpy(expr_raw + 1, expr, sizeof(expr));
        memcpy(file_raw + 1, file, sizeof(file));
        memcpy(msg_raw + 1, msg, sizeof(msg));

        pNetpAssertFailed(
            (LPCSTR)(expr_raw + 1),
            (LPCSTR)(file_raw + 1),
            42,
            (LPCSTR)(msg_raw + 1));
        CHECK(expr_raw[0] == 0xA5 && expr_raw[1 + sizeof(expr)] == 0xA5);
        CHECK(file_raw[0] == 0x5A && file_raw[1 + sizeof(file)] == 0x5A);
        CHECK(msg_raw[0] == 0x3C && msg_raw[1 + sizeof(msg)] == 0x3C);
        CHECK(GetLastError() == sentinel_err);

        /* NULL and empty optional message, line 0 and DWORD max. */
        pNetpAssertFailed((LPCSTR)(expr_raw + 1), (LPCSTR)(file_raw + 1), 0, NULL);
        pNetpAssertFailed((LPCSTR)(expr_raw + 1), (LPCSTR)(file_raw + 1), 0xFFFFFFFFUL, "");
        CHECK(GetLastError() == sentinel_err);
    }

    /* 3. Control-character sanitization and >1024-byte truncation safety. */
    {
        char long_expr[1200];
        memset(long_expr, 'A', sizeof(long_expr) - 1);
        long_expr[sizeof(long_expr) - 1] = '\0';

        pNetpAssertFailed("a\nb\rc\td\x1b", "ctrl.c", 88, "m\r\nend");
        pNetpAssertFailed(long_expr, "long.c", 1024, NULL);
        CHECK(GetLastError() == sentinel_err);
    }

    /* 4. Negative: NULL and unreadable guest pointers never trap or clobber LastError. */
    {
        LPCSTR bad = (LPCSTR)(uintptr_t)0x1000u;
        pNetpAssertFailed(NULL, NULL, 1, NULL);
        pNetpAssertFailed(bad, "bad_expr.c", 2, NULL);
        pNetpAssertFailed("bad_file", bad, 3, NULL);
        pNetpAssertFailed("bad_msg", "ok.c", 4, bad);
        pNetpAssertFailed(bad, bad, 5, bad);
        CHECK(GetLastError() == sentinel_err);
    }

    puts("PASS zero_svc_local");
    return 0;
}
