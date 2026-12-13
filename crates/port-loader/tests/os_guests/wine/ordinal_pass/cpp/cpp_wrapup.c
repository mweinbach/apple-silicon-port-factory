// VC8's two facet-registration entries transfer one reference each.
// Shutdown must run once, in reverse registration order, outside locks.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(R,F,N,...) R (WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); CHECK(F)
static BYTE raw[6];
static volatile LONG observations, order;
static BYTE *a, *b;
static void (*register_exit)(void (*)(void));
static void once_cb(void) {
    LONG flag;
    memcpy(&flag, raw + 1, 4);
    observations = 10 * observations + flag;
}
static void last_cb(void) { order = order * 10 + 5; }
static void inner_cb(void) { order = order * 10 + 2; }
static void first_cb(void) { order = order * 10 + 1; register_exit(inner_cb); }
static void *release(void *self, unsigned flags) {
    size_t refs;
    memcpy(&refs, (BYTE *)self + 8, 8);
    int which = self == a ? 4 : self == b ? 3 : 0;
    order = 10 * order + (refs == 0 && flags == 1 ? which : 0);
    return self;
}

static int thread_helpers(const char *name, int version) {
    HMODULE dll = LoadLibraryA(name);
    CHECK(dll);
    BIND(void, once, "_Once", void *, void (*)(void));
    BIND(void, init, "_Mtxinit", void *);
    BIND(void, acquire, "_Mtxlock", void *);
    BIND(void, leave, "_Mtxunlock", void *);
    BIND(void, drop, "_Mtxdst", void *);
    observations = 0;
    raw[0] = raw[5] = 0x76;
    memset(raw + 1, 0, 4);
    once(raw + 1, once_cb);
    once(raw + 1, once_cb);
    LONG flag;
    memcpy(&flag, raw + 1, 4);
    CHECK(flag == 2 && observations == 1 && raw[0] == 0x76 && raw[5] == 0x76);
    BYTE cells[42];
    memset(cells, 0x58, sizeof cells);
    init(cells + 1);
    size_t spin;
    memcpy(&spin, cells + 33, 8);
    CHECK(spin == (version >= 110 ? 4000 : 0));
    acquire(cells + 1);
    acquire(cells + 1);
    LONG depth;
    memcpy(&depth, cells + 13, 4);
    CHECK(depth == 2);
    leave(cells + 1);
    leave(cells + 1);
    memcpy(&depth, cells + 13, 4);
    CHECK(!depth);
    drop(cells + 1);
    CHECK(cells[0] == 0x58 && cells[41] == 0x58);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    CHECK(!thread_helpers("msvcp80.dll", 80));
    CHECK(!thread_helpers("msvcp90.dll", 90));
    CHECK(!thread_helpers("msvcp100.dll", 100));
    CHECK(!thread_helpers("msvcp110.dll", 110));
    CHECK(!thread_helpers("msvcp120.dll", 120));
    HMODULE dll = LoadLibraryA("msvcp80.dll"), crt = LoadLibraryA("ucrtbase.dll");
    CHECK(dll && crt);
    BIND(void, add, "?_Register@facet@locale@std@@QEAAXXZ", void *);
    BIND(void, add_static, "?facet_Register@facet@locale@std@@CAXPEAV123@@Z", void *);
    register_exit = (void *)GetProcAddress(dll, "?_Atexit@@YAXP6AXXZ@Z");
    void (*cleanup)(void) = (void *)GetProcAddress(crt, "_cexit");
    CHECK(register_exit && cleanup);
    void *table[] = {(void *)release};
    void **vt = table;
    BYTE obj[36];
    memset(obj, 0x78, sizeof obj);
    a = obj + 1;
    b = obj + 19;
    size_t refs = 1;
    memcpy(a, &vt, 8);
    memcpy(a + 8, &refs, 8);
    memcpy(b, a, 16);
    register_exit(last_cb);
    add(a);
    add_static(b);
    register_exit(first_cb);
    CHECK(!order && !memcmp(a + 8, &refs, 8) && !memcmp(b + 8, &refs, 8));
    cleanup();
    CHECK(order == 12345);
    CHECK(obj[0] == 0x78 && obj[17] == 0x78 && obj[18] == 0x78 && obj[35] == 0x78);
    cleanup();
    CHECK(order == 12345);
    puts("PASS cpp_wrapup");
    return 0;
}
