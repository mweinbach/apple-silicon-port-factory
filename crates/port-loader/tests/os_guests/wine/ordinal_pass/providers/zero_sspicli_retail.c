// Dynamic Win64 guest test for verified guest-local sspicli.dll and secur32.dll
// retail exports:
//   secur32.dll!SecpFreeMemory
//   sspicli.dll!SspiGetComputerNameForSPN
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

typedef HLOCAL  (WINAPI *fn_SecpFreeMemory)(HLOCAL);
typedef VOID    (WINAPI *fn_SspiLocalFree)(PVOID);
typedef BOOLEAN (WINAPI *fn_SspiGetComputerNameForSPN)(LPCWSTR, LPWSTR *);
int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE sec = LoadLibraryW(L"secur32.dll");
    HMODULE sspi = LoadLibraryW(L"sspicli.dll");
    CHECK(k32 != NULL && sec != NULL && sspi != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(sec) && is_port_builtin(sspi));

    GET(sec, fn_SecpFreeMemory, SecpFreeMemory);
    GET(sec, fn_SspiLocalFree, SspiLocalFree);
    GET(sspi, fn_SspiGetComputerNameForSPN, SspiGetComputerNameForSPN);

    /* Withheld exceptions in both modules still resolve to distinct non-NULL thunks. */
    const char *secur32_withheld[] = {
        "SecCacheSspiPackages",
        "SecDeleteUserModeContext",
        "SecGetLocaleSpecificEncryptionRules",
        "SecInitUserModeContext",
        "SecpTranslateName",
        "SecpTranslateNameEx",
    };
    for (size_t i = 0; i < sizeof(secur32_withheld) / sizeof(secur32_withheld[0]); i++) {
        FARPROC fp = GetProcAddress(sec, secur32_withheld[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pSecpFreeMemory);
    }

    const char *sspicli_withheld[] = {
        "CredMarshalTargetInfo",
        "CredUnmarshalTargetInfo",
        "LogonUserExExW",
        "SecCacheSspiPackages",
        "SecDeleteUserModeContext",
        "SecInitUserModeContext",
        "SeciIsProtectedUser",
        "SspiDecryptAuthIdentity",
        "SspiDecryptAuthIdentityEx",
        "SspiEncryptAuthIdentity",
        "SspiEncryptAuthIdentityEx",
        "SspiUnmarshalAuthIdentityInternal",
    };
    for (size_t i = 0; i < sizeof(sspicli_withheld) / sizeof(sspicli_withheld[0]); i++) {
        FARPROC fp = GetProcAddress(sspi, sspicli_withheld[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pSspiGetComputerNameForSPN);
    }

    /* 1. secur32!SecpFreeMemory: NULL, fixed LocalAlloc, movable LocalAlloc, invalid handle. */
    SetLastError(0x4321u);
    CHECK(pSecpFreeMemory(NULL) == NULL);
    CHECK(GetLastError() == 0x4321u);

    HLOCAL fixed = LocalAlloc(LPTR, 40);
    CHECK(fixed != NULL && LocalSize(fixed) == 40);
    CHECK(pSecpFreeMemory(fixed) == NULL);

    HLOCAL movable = LocalAlloc(LMEM_MOVEABLE, 24);
    CHECK(movable != NULL && LocalSize(movable) == 24);
    CHECK(pSecpFreeMemory(movable) == NULL);
    CHECK(LocalFlags(movable) == LMEM_INVALID_HANDLE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    SetLastError(ERROR_SUCCESS);
    CHECK(pSecpFreeMemory(movable) == movable);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    HLOCAL bogus = (HLOCAL)(uintptr_t)0xdeadbeefULL;
    SetLastError(ERROR_SUCCESS);
    CHECK(pSecpFreeMemory(bogus) == bogus);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    /* 2. sspicli!SspiGetComputerNameForSPN: positive, unaligned, cross-module free, negative. */
    BYTE raw_out[sizeof(LPWSTR) + 2];
    memset(raw_out, 0xA5, sizeof(raw_out));
    LPWSTR *unaligned_out = (LPWSTR *)(void *)(raw_out + 1);
    LPWSTR sentinel = (LPWSTR)(uintptr_t)0x12345678ULL;
    memcpy(unaligned_out, &sentinel, sizeof(sentinel));

    /* NULL target returns 0 without clobbering *ppszComputerName. */
    CHECK(pSspiGetComputerNameForSPN(NULL, unaligned_out) == 0);
    LPWSTR got = NULL;
    memcpy(&got, unaligned_out, sizeof(got));
    CHECK(got == sentinel);
    CHECK(raw_out[0] == 0xA5 && raw_out[sizeof(LPWSTR) + 1] == 0xA5);

    /* NULL output pointer returns 0. */
    CHECK(pSspiGetComputerNameForSPN(L"host.example.invalid", NULL) == 0);

    /* Positive cases with odd-byte unaligned UTF-16 input and unaligned output slot. */
    struct {
        const wchar_t *input;
        const wchar_t *expected;
        SIZE_T expected_size;
    } spn_cases[] = {
        { L".",                     L"localhost",            22u },
        { L"\\\\.",                 L"localhost",            22u },
        { L"app.example.invalid",   L"app.example.invalid",  0u  },
        { L"\\\\app.example.invalid", L"app.example.invalid", 0u },
        { L".leadingdot",           L".leadingdot",          0u  },
        { L"..",                    L"..",                   0u  },
    };
    for (size_t i = 0; i < sizeof(spn_cases) / sizeof(spn_cases[0]); i++) {
        size_t wlen = wcslen(spn_cases[i].input) + 1;
        BYTE raw_in[128];
        CHECK(wlen * sizeof(wchar_t) + 2 <= sizeof(raw_in));
        memset(raw_in, 0x77, sizeof(raw_in));
        memcpy(raw_in + 1, spn_cases[i].input, wlen * sizeof(wchar_t));
        memcpy(unaligned_out, &sentinel, sizeof(sentinel));

        CHECK(pSspiGetComputerNameForSPN((LPCWSTR)(const void *)(raw_in + 1), unaligned_out) == 1);
        CHECK(raw_out[0] == 0xA5 && raw_out[sizeof(LPWSTR) + 1] == 0xA5);
        memcpy(&got, unaligned_out, sizeof(got));
        CHECK(got != NULL);
        CHECK(wcscmp(got, spn_cases[i].expected) == 0);
        if (spn_cases[i].expected_size != 0) {
            CHECK(LocalSize(got) == spn_cases[i].expected_size);
        }
        if (i % 3 == 0) {
            CHECK(pSecpFreeMemory(got) == NULL);
        } else if (i % 3 == 1) {
            pSspiLocalFree(got);
        } else {
            CHECK(LocalFree(got) == NULL);
        }
    }

    /* Negative SPN inputs return 0 and zero *ppszComputerName. */
    const wchar_t *bad_spns[] = {
        L"",
        L"\\\\",
        L"\\single",
        L"\\\\\\triple",
        L"\\\\srv\\share",
        L"srv\\tail",
        L"HTTP/app.example.invalid",
        L"srv/inst",
    };
    for (size_t i = 0; i < sizeof(bad_spns) / sizeof(bad_spns[0]); i++) {
        memcpy(unaligned_out, &sentinel, sizeof(sentinel));
        CHECK(pSspiGetComputerNameForSPN(bad_spns[i], unaligned_out) == 0);
        memcpy(&got, unaligned_out, sizeof(got));
        CHECK(got == NULL);
    }

    puts("PASS zero_sspicli_retail");
    return 0;
}
