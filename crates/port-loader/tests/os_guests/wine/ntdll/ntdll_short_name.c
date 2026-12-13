#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

// Vista SP1 and later WDK ntifs.h, GENERATE_NAME_CONTEXT.
typedef struct {
    USHORT length, maximum;
    WCHAR *buffer;
} Counted;
typedef struct {
    USHORT checksum;
    BOOLEAN inserted;
    BYTE stem_length;
    WCHAR stem[8];
    ULONG extension_length;
    WCHAR extension[4];
    ULONG last;
} NameContext;

_Static_assert(sizeof(Counted) == 16 && offsetof(Counted, buffer) == 8, "UNICODE_STRING");
_Static_assert(sizeof(NameContext) == 36 && offsetof(NameContext, last) == 32, "context");
typedef LONG(NTAPI *Generate)(const Counted *, BOOLEAN, NameContext *, Counted *);
typedef BOOLEAN(NTAPI *Legal)(const Counted *, void *, BOOLEAN *);

int main(void) {
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    Generate generate = (void *)GetProcAddress(nt, "RtlGenerate8dot3Name");
    Legal legal = (void *)GetProcAddress(nt, "RtlIsNameLegalDOS8Dot3");
    CHECK(generate && legal);
    NameContext ctx = {0};
    WCHAR buffer[13];
    Counted out = {0, 24, buffer};
#define NEXT(input, allow, result)                                                            \
    do {                                                                                      \
        Counted src = {sizeof(input) - 2, sizeof(input), (WCHAR *)(input)};                   \
        memset(buffer, 0x55, sizeof(buffer));                                                 \
        out.length = 0;                                                                       \
        CHECK(generate(&src, allow, &ctx, &out) == 0);                                        \
        CHECK(out.length == sizeof(result) - 2 && out.maximum == 24 && out.buffer == buffer); \
        CHECK(!memcmp(buffer, result, out.length));                                           \
        CHECK(buffer[out.length / 2] == 0x5555 && legal(&out, NULL, NULL));                   \
    } while (0)
    SetLastError(0x43524c54);
    NEXT(L"Alpha Beta.txt", 0, L"ALPHAB~1.TXT");
    NEXT(L"Alpha Beta.txt", 0, L"ALPHAB~2.TXT");
    NEXT(L"Alpha Beta.txt", 0, L"ALPHAB~3.TXT");
    NEXT(L"Alpha Beta.txt", 0, L"ALPHAB~4.TXT");
    CHECK(ctx.last == 4 && !ctx.inserted && ctx.stem_length == 6 && ctx.extension_length == 4);
    NEXT(L"Alpha Beta.txt", 0, L"AL96F8~1.TXT");
    CHECK(ctx.last == 1 && ctx.inserted && ctx.checksum == 0x8f69);
    ctx.last = 9;
    NEXT(L"Alpha Beta.txt", 0, L"AL96F~10.TXT");
    ctx.last = 999998;
    NEXT(L"Alpha Beta.txt", 0, L"A~999999.TXT");
    Counted src = {28, 30, L"Alpha Beta.txt"};
    CHECK((ULONG)generate(&src, 0, &ctx, &out) == 0xc0000427U);
    CHECK(ctx.last == 999999 && out.length == 24 && buffer[0] == 'A');
    memset(&ctx, 0, sizeof(ctx));
    NEXT(L"a.txt7", 0, L"AB720~1.TXT");
    memset(&ctx, 0, sizeof(ctx));
    NEXT(L"....Report+Notes.[x]", 0, L"REPORT~1._X_");
    memset(&ctx, 0, sizeof(ctx));
    NEXT(L"r\u00e9sum\u00e9.md", 0xff, L"R\u00c9SUM~1.MD");
    out.maximum = 23;
    CHECK((ULONG)generate(&src, 0, &ctx, &out) == 0xc0000023U);
    CHECK(ctx.last == 1);
    CHECK(GetLastError() == 0x43524c54);
    CHECK(FreeLibrary(nt));
    puts("PASS ntdll_short_name");
    return 0;
}
