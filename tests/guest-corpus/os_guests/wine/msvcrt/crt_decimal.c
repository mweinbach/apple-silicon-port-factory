// Both the ten-byte _LDOUBLE and the padded three-DWORD form are passed
// indirectly on Win64. Keep the output deliberately unaligned.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    uint32_t lo, hi, sign_exp;
} Padded80;
typedef struct {
    uint8_t bytes[10];
} Packed80;

static int check_decimal(const WCHAR *name) {
    HMODULE crt = LoadLibraryW(name);
    CHECK(crt);
    int(__cdecl * convert)(Padded80, int, int, void *) = (void *)GetProcAddress(crt, "$I10_OUTPUT");
    int(__cdecl * packed)(Packed80, int, int, void *) = (void *)GetProcAddress(crt, "$I10_OUTPUT");
    CHECK(convert && packed);
    unsigned char buf[28];
    memset(buf, 0x5a, sizeof(buf));
    CHECK(convert((Padded80){0, 0x9a5db800u, 0xabcd4013u}, 2, 1, buf + 1) == 1);
    CHECK(buf[1] == 7 && !buf[2] && buf[3] == ' ' && buf[4] == 7);
    CHECK(!memcmp(buf + 5, "1264567", 8));
    CHECK(buf[0] == 0x5a && buf[15] == 0x5a);
    memset(buf, 0x5a, sizeof(buf));
    Packed80 v = {{1, 0, 0, 0, 0, 0, 0, 0x80, 0xff, 0x3f}};
    CHECK(packed(v, 30, 0, buf + 1) == 1);
    CHECK(buf[1] == 1 && !buf[2] && buf[3] == ' ' && buf[4] == 21);
    CHECK(!memcmp(buf + 5, "100000000000000000011", 22));
    CHECK(buf[0] == 0x5a && buf[27] == 0x5a);
    memset(buf, 0x5a, sizeof(buf));
    CHECK(convert((Padded80){1, 0x80000000u, 0xffffu}, 1, 0, buf + 1) == 0);
    CHECK(buf[1] == 1 && !buf[2] && buf[3] == '-' && buf[4] == 6);
    CHECK(!memcmp(buf + 5, "1#SNAN", 7));
    CHECK(buf[0] == 0x5a && buf[12] == 0x5a);
    CHECK(FreeLibrary(crt));
    return 0;
}

int main(void) {
    CHECK(!check_decimal(L"msvcrt.dll"));
    CHECK(!check_decimal(L"msvcr120.dll"));
    CHECK(!check_decimal(L"msvcr120_app.dll"));
    puts("PASS crt_decimal");
    return 0;
}
