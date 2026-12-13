// Exercise dynamic resolution and the caller-owned NT contexts from Win64.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, symbol, ...)                                                 \
    void(WINAPI * symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)

static int digest_calls(HMODULE dll) {
    BIND(dll, A_SHAInit, BYTE *);
    BIND(dll, A_SHAUpdate, BYTE *, const BYTE *, UINT);
    BIND(dll, A_SHAFinal, BYTE *, ULONG *);
    BIND(dll, MD4Init, BYTE *);
    BIND(dll, MD4Update, BYTE *, const BYTE *, UINT);
    BIND(dll, MD4Final, BYTE *);
    static const BYTE data[] = "1234567890123456789012345678901234567890"
                               "1234567890123456789012345678901234567890";
    static const BYTE sha1[20] = {0x50, 0xab, 0xf5, 0x70, 0x6a, 0x15, 0x09, 0x90, 0xa0, 0x8b,
                                  0x2c, 0x5e, 0xa4, 0x0f, 0xa0, 0xe5, 0x85, 0x55, 0x47, 0x32};
    static const BYTE md4[16] = {0xe3, 0x3b, 0x4d, 0xdc, 0x9c, 0x38, 0xf2, 0x19,
                                 0x9c, 0x3e, 0x7b, 0x16, 0x4f, 0xcc, 0x05, 0x36};
    BYTE s[118], m[106], resumed[118], resumed_m[106];
    ULONG out[5];
    memset(s, 0xab, sizeof(s));
    memset(m, 0xcd, sizeof(m));
    A_SHAInit(s + 1);
    MD4Init(m + 1);
    A_SHAUpdate(s + 1, data, 63);
    MD4Update(m + 1, data, 63);
    CHECK(s[49] == 63 && m[17] == 0xf8 && m[18] == 1);
    memcpy(resumed, s, sizeof(s));
    memcpy(resumed_m, m, sizeof(m));
    A_SHAUpdate(resumed + 1, data + 63, 17);
    MD4Update(resumed_m + 1, data + 63, 17);
    A_SHAFinal(resumed + 1, out);
    MD4Final(resumed_m + 1);
    CHECK(!memcmp(out, sha1, 20));
    CHECK(!memcmp(resumed_m + 89, md4, 16));
    CHECK(!memcmp(resumed_m + 1, md4, 16));
    CHECK(resumed[0] == 0xab && resumed[24] == 0xab && resumed[117] == 0xab);
    CHECK(resumed_m[0] == 0xcd && resumed_m[105] == 0xcd);
    CHECK(resumed[49] == 0 && resumed_m[17] == 0x80 && resumed_m[18] == 2);
    return 0;
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt && !digest_calls(nt));
#ifdef WITH_ADVAPI32
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(adv && !digest_calls(adv));
    CHECK(FreeLibrary(adv));
#endif
    puts("PASS ntdll_digests");
    return 0;
}
