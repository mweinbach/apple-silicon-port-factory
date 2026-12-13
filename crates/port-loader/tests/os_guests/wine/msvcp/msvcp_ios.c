// Win64 _Smanip<int> sret, callback round trip and ios_base word ownership.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    void(__cdecl *apply)(void *, int);
    int argument;
} Manip;

typedef void(__cdecl *Callback)(int, void *, int);
static volatile int callback_count, callback_event, callback_argument;
static void *volatile callback_stream;

static void __cdecl observe(int event, void *stream, int argument) {
    ++callback_count;
    callback_event = event;
    callback_stream = stream;
    callback_argument = argument;
}

#define BIND(result, local, decorated, ...)                                       \
    result(__cdecl *local)(__VA_ARGS__) = (void *)GetProcAddress(lib, decorated); \
    CHECK(local != NULL)

static int probe(const WCHAR *name) {
    HMODULE lib = LoadLibraryW(name);
    CHECK(lib != NULL);
    BIND(void *, ctor, "??0ios_base@std@@IEAA@XZ", void *);
    BIND(void, init, "?_Init@ios_base@std@@IEAAXXZ", void *);
    BIND(void, dtor, "??1ios_base@std@@UEAA@XZ", void *);
    BIND(int64_t, setprec, "?precision@ios_base@std@@QEAA_J_J@Z", void *, int64_t);
    BIND(int64_t, prec, "?precision@ios_base@std@@QEBA_JXZ", void *);
    BIND(Manip, setbase, "?setbase@std@@YA?AU?$_Smanip@H@1@H@Z", int);
    BIND(int, flags, "?flags@ios_base@std@@QEBAHXZ", void *);
    BIND(int, xalloc, "?xalloc@ios_base@std@@SAHXZ", void);
    BIND(LONG *, iword, "?iword@ios_base@std@@QEAAAEAJH@Z", void *, int);
    BIND(void **, pword, "?pword@ios_base@std@@QEAAAEAPEAXH@Z", void *, int);
    BIND(void, reg, "?register_callback@ios_base@std@@QEAAXP6AXW4event@12@AEAV12@H@ZH@Z", void *, Callback,
         int);
    BIND(void *, copyfmt, "?copyfmt@ios_base@std@@QEAAAEAV12@AEBV12@@Z", void *, void *);
    BIND(void, clear, "?clear@ios_base@std@@QEAAXH@Z", void *, int);
    BIND(int, state, "?rdstate@ios_base@std@@QEBAHXZ", void *);
    BIND(unsigned char, fail, "??7ios_base@std@@QEBA_NXZ", void *);
    unsigned char a[80], b[80];
    memset(a, 0xa5, sizeof(a));
    memset(b, 0x5a, sizeof(b));
    void *x = a + 1, *y = b + 3;
    CHECK(ctor(x) == x && ctor(y) == y);
    init(x);
    init(y);
    CHECK(setprec(x, INT64_C(0x100000007)) == 6 && prec(x) == INT64_C(0x100000007));
    Manip fmt = setbase(16);
    CHECK(fmt.apply && fmt.argument == 16);
    fmt.apply(x, fmt.argument);
    CHECK(flags(x) == 0x801);
    clear(y, 0x108);
    CHECK(state(y) == 0);
    clear(y, 2);
    CHECK(fail(y) && !fail(x));
    int index = xalloc();
    CHECK(index >= 0 && *iword(x, index) == 0 && *pword(x, index) == NULL);
    *iword(x, index) = -17;
    *pword(x, index) = y;
    callback_count = 0;
    reg(x, observe, -91);
    CHECK(copyfmt(y, x) == y);
    CHECK(callback_count == 1 && callback_event == 2 && callback_stream == y && callback_argument == -91);
    CHECK(prec(y) == prec(x) && state(y) == 2 && flags(y) == flags(x));
    CHECK(*pword(y, index) == y && *iword(y, index) == -17);
    *iword(y, index) = 903;
    CHECK(*iword(x, index) == -17);
    dtor(x);
    CHECK(callback_count == 2 && callback_event == 0 && callback_stream == x);
    CHECK(*iword(y, index) == 903);
    dtor(y);
    CHECK(callback_count == 3 && callback_stream == y);
    CHECK(a[0] == 0xa5 && a[73] == 0xa5 && b[2] == 0x5a && b[75] == 0x5a);
    CHECK(FreeLibrary(lib));
    return 0;
}

int main(void) {
    CHECK(probe(L"msvcp140.dll") == 0);
    CHECK(probe(L"msvcp_win.dll") == 0);
    puts("PASS msvcp_ios");
    return 0;
}
