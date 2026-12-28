// Counted fields and zero runs in the VC8-12 Win64 num_put ABI.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(R, F, N, ...) R (WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); CHECK(F)
#define STREAM(F,T,S) "?" F "@?$basic_streambuf@" T "U?$char_traits@" T "@std@@@std@@" S
#define FPUT(T,S) "?_Fput@?$num_put@" T "V?$ostreambuf_iterator@" T "U?$char_traits@" T \
    "@std@@@std@@@std@@AEBA?AV?$ostreambuf_iterator@" T "U?$char_traits@" T "@std@@@2@V32@AEAVios_base@2@" T "PEBD_K" S "@Z"
#define HEX(T,S) "?_Hexdig@?$num_get@" T "V?$istreambuf_iterator@" T "U?$char_traits@" T "@std@@@std@@@std@@AEBAH" S "@Z"

static int run(const char *name, int version, int wide) {
    HMODULE dll = LoadLibraryA(name);
    CHECK(dll);
    BIND(const void *, classic, "?classic@locale@std@@SAAEBV12@XZ", void);
    const char *inits[] = { STREAM("_Init","D","IEAAXXZ"), STREAM("_Init","G","IEAAXXZ"), STREAM("_Init","_W","IEAAXXZ") };
    const char *sets[] = { STREAM("setp","D","IEAAXPEAD0@Z"), STREAM("setp","G","IEAAXPEAG0@Z"), STREAM("setp","_W","IEAAXPEA_W0@Z") };
    const char *puts[] = { FPUT("D","333"), FPUT("G","333"), FPUT("_W","444") };
    const char *digits[] = { HEX("D","DDDD"), HEX("G","GGGG"), HEX("_W","_W000") };
    BIND(void, init, inits[wide], void *);
    BIND(void, setp, sets[wide], void *, void *, void *);
    BIND(void *, put, puts[wide], const void *, void *, const void *, void *, WORD, const char *,
         size_t, size_t, size_t, size_t);
    BYTE facet[26] = {0}, storage[114] = {0}, io[74] = {0}, src[26] = {0}, dst[26], text[40];
    int prefix = version == 80 ? 8 : 0;
    BYTE *buf = storage + 1, *first = src + 1, *out = dst + 1;
    int size = wide ? 2 : 1;
    int flags = 0x104;
    int64_t width = 16;
    const void *loc = classic();
    CHECK(loc);
    memset(dst, 0xbc, sizeof dst);
    memset(text, 0xfa, sizeof text);
    init(buf);
    setp(buf, text + 1, text + 1 + 16 * size);
    if (prefix) first[0] = 0x89;
    memcpy(first + prefix + 8, &buf, 8);
    memcpy(io + 25, &flags, 4);
    memcpy(io + 41, &width, 8);
    memcpy(io + 65, &loc, 8);
    CHECK(put(facet + 1, out, first, io + 1, '_', "-12.3e+4!", 1, 2, 3, 8) == out);
    CHECK(!out[prefix] && !first[prefix] && !memcmp(out + prefix + 8, &buf, 8));
    CHECK(!prefix || out[0] == 0x89);
    CHECK(dst[0] == 0xbc && dst[17 + prefix] == 0xbc);
    CHECK(text[0] == 0xfa && text[1 + 16 * size] == 0xfa);
    const char *expected = version >= 110 ? "-__120.003000e+4" : "-__120.003000E+4";
    for (int i = 0; i != 16; ++i) {
        CHECK(text[1+i*size] == expected[i]);
        CHECK(!wide || !text[2+i*size]);
    }
    memcpy(&width, io + 41, 8);
    CHECK(!width && !memcmp(io + 65, &loc, 8));
    memset(text, 0xab, sizeof text);
    setp(buf, text + 1, text + 1 + size);
    CHECK(put(facet + 1, out, first, io + 1, ' ', "1.2", 1, 0, 0, 3) == out);
    CHECK(out[prefix] == 1 && !first[prefix] && text[1] == '1' && text[1 + size] == 0xab);
    if (version == 90 || version == 100) {
        BIND(int, digit, digits[wide], const void *, WORD, WORD, WORD, WORD);
        CHECK(digit(facet + 1, 'f', '0', 'a', 'A') == 15);
        CHECK(digit(facet + 1, 'A', '0', 'a', 'A') == 10);
        CHECK(digit(facet + 1, 'g', '0', 'a', 'A') == -1);
        CHECK(digit(facet + 1, 54, 50, 53, 51) == 4);
        if (wide) CHECK(digit(facet + 1, 0xff19, 0xff10, 0xff41, 0xff21) == 9);
    }
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    for (int wide = 0; wide < 3; ++wide) {
        CHECK(!run("msvcp80.dll", 80, wide));
        CHECK(!run("msvcp90.dll", 90, wide));
        CHECK(!run("msvcp100.dll", 100, wide));
        CHECK(!run("msvcp110.dll", 110, wide));
        CHECK(!run("msvcp120.dll", 120, wide));
        CHECK(!run("msvcp120_app.dll", 120, wide));
    }
    puts("PASS cpp_float_fields");
    return 0;
}
