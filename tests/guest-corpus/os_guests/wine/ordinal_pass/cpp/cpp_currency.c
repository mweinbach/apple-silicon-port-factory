// VC6 through VC9 money_base::pattern member return and monetary string ABI.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(R,F,N,...) R (WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll,N); CHECK(F)
#define BASE "?$_Mpunct@D@std@@"
#define STR "?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@"
static int WINAPI custom_digits(const void *obj) { return obj ? 17 : -1; }
static void *WINAPI custom_pattern(const void *obj, BYTE *dst) {
    if (!obj) return NULL;
    memcpy(dst, "v$+x", 4);
    return dst;
}
static int run(const char *module, unsigned ver) {
    HMODULE dll = LoadLibraryA(module);
    CHECK(dll);
    BIND(void *, build, "??0?$moneypunct@D$0A@@std@@QEAA@_K@Z", void *, size_t);
    BIND(int, digits, "?frac_digits@" BASE "QEBAHXZ", const void *);
    BIND(void *, format, "?neg_format@" BASE "QEBA?AUpattern@money_base@2@XZ", const void *, void *);
    BIND(void *, sign, "?negative_sign@" BASE "QEBA?AV" STR "2@XZ", const void *, void *);
    BIND(void, destroy, "??1" STR "std@@QEAA@XZ", void *);
    BIND(void, pattern, ver == 60 ? "?_Makpat@" BASE "AEAAXAEAUpattern@money_base@2@DDD@Z" :
        "?_Makpat@" BASE "AEAAXAEAUpattern@money_base@2@III@Z", const void *, void *, unsigned, unsigned, unsigned);
    BYTE raw[82], result[42], order[6];
    memset(raw, 0x57, sizeof raw);
    memset(result, 0xa5, sizeof result);
    memset(order, 0x66, sizeof order);
    BYTE *obj = raw+1, *out = result+1, *pat = order+1;
    CHECK(build(obj, UINT64_C(0x100000007)) == obj);
    CHECK(!digits(obj));
    CHECK(format(obj, pat) == pat);
    CHECK(!memcmp(pat, ver == 60 ? "$+vx" : "$+xv", 4));
    pattern(obj, pat, 0, 1, 1);
    CHECK(!memcmp(pat, ver == 60 ? "$vx+" : "+$vx", 4));
    pattern(obj, pat, 3, 0, 4);
    CHECK(!memcmp(pat, ver == 60 ? "$+vx" : "$+xv", 4));
    CHECK(sign(obj, out) == out);
    size_t n;
    memcpy(&n, out + (ver == 60 ? 16 : 24), 8);
    CHECK(n == 1);
    BYTE *p = out+8;
    if (ver == 60) memcpy(&p, out+8, 8);
    CHECK(p && p[0] == '-' && !p[1]);
    destroy(out);
    CHECK(result[0] == 0xa5 && result[ver == 60 ? 33 : 41] == 0xa5);
    void **vt, *mine[10], **other = mine;
    memcpy(&vt, obj, 8);
    CHECK(vt && vt[0] && vt[9]);
    memcpy(mine, vt, sizeof mine);
    mine[7] = (void *)custom_digits;
    mine[9] = (void *)custom_pattern;
    memcpy(obj, &other, 8);
    CHECK(digits(obj) == 17);
    CHECK(format(obj, pat) == pat && !memcmp(pat, "v$+x", 4));
    CHECK(order[0] == 0x66 && order[5] == 0x66);
    memcpy(obj, &vt, 8);
    void *(*drop)(void *, unsigned) = (void *)vt[0];
    CHECK(drop(obj, 0) == obj);
    CHECK(raw[0] == 0x57 && raw[ver == 60 ? 73 : 81] == 0x57);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    CHECK(!run("msvcp60.dll",60));
    CHECK(!run("msvcp80.dll",80));
    CHECK(!run("msvcp90.dll",90));
    puts("PASS cpp_currency");
    return 0;
}
