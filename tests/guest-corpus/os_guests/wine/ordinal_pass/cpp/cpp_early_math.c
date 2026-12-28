// Legacy numeric traits, internal conversions, and code page locale handles.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(R,F,N,...) R (WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll,N); CHECK(F)
static int traits(const char *name, int early) {
    HMODULE dll = LoadLibraryA(name);
    CHECK(dll);
    BIND(float, nan_f, early ? "?_Nanv@?$_Ctr@M@std@@SAMM@Z" : "?_Nanv@?$_Ctraits@M@std@@SAMM@Z", float);
    BIND(double, inf, early ? "?_Infv@?$_Ctr@O@std@@SAOO@Z" : "?_Infv@?$_Ctraits@O@std@@SAOO@Z", double);
    const uint64_t *cm = (void *)GetProcAddress(dll, "?_Cm@?5???$log@N@std@@YA?AV?$complex@N@1@AEBV21@@Z@4NB");
    const uint32_t *nan_value = (void *)GetProcAddress(dll, "_FNan");
    CHECK(cm && *cm == 0x3fe62e4000000000ULL && nan_value);
    union { float f; uint32_t u; } a = {nan_f(-1)};
    union { double d; uint64_t u; } b = {inf(-1)};
    CHECK(a.u == (early ? 0xffc00000u : 0x7fc00000u) && a.u == *nan_value);
    CHECK(b.u == 0x7ff0000000000000ULL);
    if (early) {
        const uint32_t *r = (void *)GetProcAddress(dll, "?_R2@?BN@???$_Fabs@M@std@@YAMAEBV?$complex@M@1@PEAH@Z@4MB");
        CHECK(r && *r == 0x3fb504f3);
        BIND(const char *, yes, "?_Getyes@_Locinfo@std@@QEBAPEBDXZ", void *);
        BIND(const char *, no, "?_Getno@_Locinfo@std@@QEBAPEBDXZ", void *);
        BYTE guard[] = {31, 54, 86};
        CHECK(!strcmp(yes(guard + 1), "yes") && !strcmp(no(guard + 1), "no"));
        BIND(void *, copy, "??4?$_Ctr@M@std@@QEAAAEAV01@AEBV01@@Z", void *, void *);
        CHECK(copy(guard+1, guard) == guard+1 && guard[1] == 54 && guard[2] == 86);
    }
    return 0;
}
static int files(const char *module, const char *crt) {
    HMODULE dll = LoadLibraryA(module);
    CHECK(dll);
    BIND(void *, open_shared, "?_Xfsopen@std@@YAPEAU_iobuf@@PEB_W0H@Z", LPCWSTR, LPCWSTR, int);
    dll = LoadLibraryA(crt);
    CHECK(dll);
    BIND(int, close_file, "fclose", void *);
    WCHAR dir[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(dir, L"cpf", 0, file));
    void *stream = open_shared(file, L"rb", 64);
    CHECK(stream && !close_file(stream));
    CHECK(DeleteFileW(file));
    CHECK(!open_shared(file, L"rb", 64));
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    CHECK(!traits("msvcp60.dll", 1));
    CHECK(!traits("msvcp80.dll", 0));
    CHECK(!traits("msvcp90.dll", 0));
    CHECK(!files("msvcp80.dll", "msvcr80.dll"));
    CHECK(!files("msvcp90.dll", "msvcr90.dll"));
    HMODULE dll = LoadLibraryA("msvcp80.dll");
    CHECK(dll);
    BIND(double, d, "__Stodx", const char *, char **, int, int *);
    BIND(double, ld, "__Stoldx", const char *, char **, int, int *);
    BIND(float, f, "__Stofx", const char *, char **, int, int *);
    char *end = NULL;
    int err = -1;
    CHECK(d(" -123456789.875e2!", &end, -2, &err) == -123456789.875 && *end == '!' && !err);
    CHECK(f("2.5e1", &end, 0, &err) == 25 && !*end && !err);
    CHECK(ld("1e401", &end, 0, &err) > 1e300 && err == 1);
    dll = LoadLibraryA("msvcp100.dll");
    CHECK(dll);
    BIND(void *, loc, "_GetLocaleForCP", unsigned);
    void *cp = loc(1252);
    CHECK(cp && loc(932) && cp != loc(932) && cp == loc(1252) && !loc(0xfffffffeu));
    puts("PASS cpp_early_math");
    return 0;
}
