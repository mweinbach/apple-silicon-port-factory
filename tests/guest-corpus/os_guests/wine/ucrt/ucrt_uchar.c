// The UCRT mbstate_t has eight bytes even when a legacy CRT builds the test.
#define __LARGE_MBSTATE_T
#undef _WIN32_WINNT
#include "check.h"
#include <errno.h>
#include <stddef.h>
#include <uchar.h>

_Static_assert(sizeof(mbstate_t) == 8, "UCRT mbstate_t");
_Static_assert(offsetof(mbstate_t, _Byte) == 4 && offsetof(mbstate_t, _State) == 6, "UCRT state fields");
typedef size_t(__cdecl *decode16_fn)(char16_t *, const char *, size_t, mbstate_t *);
typedef size_t(__cdecl *decode32_fn)(char32_t *, const char *, size_t, mbstate_t *);
typedef size_t(__cdecl *encode16_fn)(char *, char16_t, mbstate_t *);
typedef size_t(__cdecl *encode32_fn)(char *, char32_t, mbstate_t *);

int main(void) {
    HMODULE mod = LoadLibraryW(L"ucrtbase.dll");
    CHECK(mod);
    decode16_fn read16 = (void *)GetProcAddress(mod, "mbrtoc16");
    decode32_fn read32 = (void *)GetProcAddress(mod, "mbrtoc32");
    encode16_fn write16 = (void *)GetProcAddress(mod, "c16rtomb");
    encode32_fn write32 = (void *)GetProcAddress(mod, "c32rtomb");
    int *(__cdecl * err)(void) = (void *)GetProcAddress(mod, "_errno");
    CHECK(read16 && read32 && write16 && write32 && err);

    const char utf8[] = "\xf0\x9f\x98\x80!";
    unsigned char state_bytes[10] = {0xcc, 0, 0, 0, 0, 0, 0, 0, 0, 0xcc};
    mbstate_t *ps = (void *)(state_bytes + 1), copy;
    char16_t unit = 0x1234;
    char32_t scalar = 0xdeadbeef;
    *err() = 123;
    CHECK(read32(&scalar, utf8, 2, ps) == (size_t)-2 && scalar == 0xdeadbeef);
    memcpy(&copy, ps, sizeof(copy));
    CHECK(copy._Wchar == 31 && copy._Byte == 4 && copy._State == 2);
    CHECK(read32(&scalar, utf8 + 2, 3, &copy) == 2 && scalar == 0x1f600);
    CHECK(read16(&unit, utf8 + 2, 3, ps) == 2 && unit == 0xd83d);
    CHECK(read16(&unit, utf8 + 4, 0, ps) == (size_t)-3 && unit == 0xde00);
    CHECK(read16(&unit, utf8 + 4, 1, ps) == 1 && unit == '!');
    CHECK(read16(&unit, utf8 + 5, 1, ps) == 0 && unit == 0);
    CHECK(read32(&scalar, NULL, 0, ps) == 0 && scalar == 0x1f600);
    char out[6] = "xxxxx";
    CHECK(write16(out, 0xd83d, ps) == 0 && out[0] == 'x');
    CHECK(write16(out, 0xde00, ps) == 4 && !memcmp(out, utf8, 4) && out[4] == 'x');
    CHECK(write32(out, 0x20ac, ps) == 3 && !memcmp(out, "\xe2\x82\xac", 3));
    CHECK(*err() == 123 && state_bytes[0] == 0xcc && state_bytes[9] == 0xcc);
    CHECK(read32(&scalar, "\xed\xa0\x80", 3, ps) == (size_t)-1 && *err() == EILSEQ);
    CHECK(write32(out, 0x110000, ps) == (size_t)-1 && *err() == EILSEQ);
    CHECK(write16(out, 0xdc00, ps) == (size_t)-1 && *err() == EILSEQ);
    CHECK(write32(out, 0, ps) == 1 && out[0] == 0);
    CHECK(FreeLibrary(mod));
    puts("PASS ucrt_uchar");
    return 0;
}
