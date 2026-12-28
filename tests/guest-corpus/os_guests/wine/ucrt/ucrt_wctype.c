#undef _WIN32_WINNT
#include "check.h"

/* The high 48 bits of Win64 wint_t and wctype_t input slots are undefined.
 * Write explicit nonzero bits, then branch to the acquired PE import. */
extern int call_wide(uint64_t, uint64_t, FARPROC);
__asm__(".text\n.p2align 4\n.globl call_wide\n"
        "call_wide:\n"
        "movabsq $0xcacebeefcafe0000, %rax\n orq %rax,%rcx\n"
        "jmpq *%r8\n");

#define CLASS(s, m) {"isw" s, "_o_isw" s, "_isw" s "_l", m}
int main(void) {
    static const struct {
        const char *plain, *os, *localized;
        unsigned mask;
    } functions[] = {CLASS("alpha", 0x103), CLASS("alnum", 0x107), CLASS("digit", 4),
                     CLASS("xdigit", 0x80), CLASS("upper", 1),     CLASS("lower", 2),
                     CLASS("print", 0x157), CLASS("graph", 0x117), CLASS("punct", 0x10),
                     CLASS("space", 8),     CLASS("cntrl", 0x20),  CLASS("blank", 0x40)};
    static const struct {
        unsigned short c, bits;
    } checks[] = {{0, 0x20},     {'\t', 0x28},   {'\n', 0x28},   {' ', 0x48},     {'!', 0x10},
                  {'5', 0x84},   {'A', 0x181},   {'z', 0x102},   {0x85, 0x28},    {0xa0, 8},
                  {0xaa, 0x112}, {0xad, 0x30},   {0xb2, 0x14},   {0xd7, 0x10},    {0xe4, 0x102},
                  {0xff, 0x102}, {0x3a9, 0x101}, {0x3000, 0x48}, {0x3042, 0x100}, {0xffff, 0}};
    HMODULE h = LoadLibraryW(L"ucrtbase.dll");
    CHECK(h);
    const unsigned short *base = (void *)GetProcAddress(h, "_wctype");
    const unsigned short *(__cdecl * table)(void) = (void *)GetProcAddress(h, "__pwctype_func");
    CHECK(base && table && base[0] == 0 && table() == base + 1);
    for (size_t j = 0; j < sizeof(checks) / sizeof(*checks); ++j) {
        if (checks[j].c < 256)
            CHECK(base[checks[j].c + 1] == checks[j].bits);
    }
    void *(__cdecl * create)(int, const wchar_t *) = (void *)GetProcAddress(h, "_wcreate_locale");
    void(__cdecl * release)(void *) = (void *)GetProcAddress(h, "_free_locale");
    CHECK(create && release);
    void *loc = create(2, L"ja-JP");
    CHECK(loc);
    FARPROC core = GetProcAddress(h, "_o_iswctype");
    FARPROC other = GetProcAddress(h, "_o_is_wctype");
    CHECK(core && other);
    for (size_t i = 0; i < sizeof(functions) / sizeof(*functions); ++i) {
        FARPROC plain = GetProcAddress(h, functions[i].plain);
        FARPROC os = GetProcAddress(h, functions[i].os);
        FARPROC localized = GetProcAddress(h, functions[i].localized);
        CHECK(plain && os && localized);
        for (size_t j = 0; j < sizeof(checks) / sizeof(*checks); ++j) {
            unsigned short c = checks[j].c;
            int bits = (int)(checks[j].bits & functions[i].mask);
            int expected = functions[i].mask == 0x40 ? (c == '\t' || bits != 0) : bits;
            uint64_t mask = UINT64_C(0xbbbbaaaacccc0000) | functions[i].mask;
            CHECK(call_wide(c, mask, core) == bits);
            CHECK(call_wide(c, mask, other) == bits);
            CHECK(call_wide(c, 0, plain) == expected);
            CHECK(call_wide(c, 0, os) == expected);
            CHECK(call_wide(c, (uintptr_t)loc, localized) == expected);
        }
    }
    release(loc);
    CHECK(FreeLibrary(h));
    puts("PASS ucrt_wctype");
    return 0;
}
