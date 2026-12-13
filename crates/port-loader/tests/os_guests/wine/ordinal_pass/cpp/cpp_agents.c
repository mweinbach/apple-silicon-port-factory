// The VC10/11/12 public Concurrency::agent state machine.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(R,F,N,...) R (WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); CHECK(F)
static int test(const char *name) {
    HMODULE dll = LoadLibraryA(name);
    CHECK(dll);
    BIND(void *, ctor, "??0agent@Concurrency@@QEAA@XZ", void *);
    BIND(void, dtor, "??1agent@Concurrency@@UEAA@XZ", void *);
    BIND(BYTE, cancel, "?cancel@agent@Concurrency@@QEAA_NXZ", void *);
    BIND(BYTE, start, "?start@agent@Concurrency@@QEAA_NXZ", void *);
    BIND(BYTE, done, "?done@agent@Concurrency@@IEAA_NXZ", void *);
    BIND(int, status, "?status@agent@Concurrency@@QEAA?AW4agent_status@2@XZ", void *);
    BIND(int, wait, "?wait@agent@Concurrency@@SA?AW4agent_status@2@PEAV12@I@Z", void *, unsigned);
    BIND(void, one, "?wait_for_one@agent@Concurrency@@SAX_KPEAPEAV12@AEAW4agent_status@2@AEA_KI@Z", size_t, void **, int *, size_t *, unsigned);
    BIND(void, all, "?wait_for_all@agent@Concurrency@@SAX_KPEAPEAV12@PEAW4agent_status@2@I@Z", size_t, void **, int *, unsigned);
    BYTE storage[2][1026];
    memset(storage, 0xac, sizeof storage);
    void *a = storage[0] + 1, *b = storage[1] + 1;
    void *entries[] = {a, b};
    CHECK(ctor(a) == a && ctor(b) == b);
    CHECK(status(a) == 0 && status(b) == 0);
    CHECK(cancel(b) && !cancel(b) && !start(b) && !done(b));
    CHECK(status(b) == 4 && wait(b, 0) == 4);
    size_t index = 42;
    int result[] = {-1,-1,-1};
    one(2, entries, result, &index, 0);
    CHECK(index == 1 && result[0] == 4 && result[1] == -1);
    CHECK(done(a) && !done(a) && !start(a));
    all(2, entries, result, 0);
    CHECK(result[0] == 3 && result[1] == 4 && result[2] == -1);
    dtor(b);
    dtor(a);
    CHECK(storage[0][0] == 0xac && storage[0][1025] == 0xac);
    CHECK(storage[1][0] == 0xac && storage[1][1025] == 0xac);
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    CHECK(!test("msvcp100.dll"));
    CHECK(!test("msvcp110.dll"));
    CHECK(!test("msvcp120.dll"));
    CHECK(!test("msvcp120_app.dll"));
    puts("PASS cpp_agents");
    return 0;
}
