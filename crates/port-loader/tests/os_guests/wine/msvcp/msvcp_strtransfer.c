// A guest allocator can acquire an existing strstreambuf allocation via str().
// The fresh block may be released, but the guest's newly frozen one must not be.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(R, F, N, ...)                                       \
    R(__cdecl *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); \
    CHECK(F != NULL)
#define SB "?$basic_streambuf@DU?$char_traits@D@std@@@std@@"
static BYTE pool[3][50];
static BYTE *(__cdecl *take)(void *);
static void *stream;
static BYTE *volatile owner;
static void *volatile released[4];
static volatile unsigned allocated, freed, transfer;
static void *__cdecl allocate(size_t n) {
    if (allocated >= 3 || n != (allocated ? 48 : 32))
        return NULL;
    if (transfer == 1)
        owner = take(stream);
    BYTE *p = pool[allocated++];
    memset(p, 0xde, 50);
    return p + 1;
}
static void __cdecl release(void *p) {
    if (transfer == 2)
        owner = take(stream);
    if (freed < 4)
        released[freed++] = p;
}
static int run(const WCHAR *name) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll);
    BIND(void *, ctor, "??0strstreambuf@std@@QEAA@P6APEAX_K@ZP6AXPEAX@Z@Z", void *, void *(*)(size_t),
         void (*)(void *));
    BIND(void, dtor, "??1strstreambuf@std@@UEAA@XZ", void *);
    BIND(void, freeze, "?freeze@strstreambuf@std@@QEAAX_N@Z", void *, BYTE);
    BIND(int64_t, count, "?pcount@strstreambuf@std@@QEBA_JXZ", void *);
    BIND(int64_t, write, "?sputn@" SB "QEAA_JPEBD_J@Z", void *, const void *, int64_t);
    BIND(int, put, "?sputc@" SB "QEAAHD@Z", void *, BYTE);
    take = (void *)GetProcAddress(dll, "?str@strstreambuf@std@@QEAAPEADXZ");
    CHECK(take);
    BYTE raw[162], seq[32];
    memset(raw, 0x55, sizeof(raw));
    memset(seq, 0x80, sizeof(seq));
    allocated = freed = transfer = 0;
    owner = NULL;
    stream = raw + 1;
    CHECK(ctor(stream, allocate, release) == stream);
    CHECK(write(stream, seq, 32) == 32 && allocated == 1);
    transfer = 1;
    CHECK(put(stream, '!') == -1 && count(stream) == 32);
    CHECK(allocated == 2 && owner == pool[0] + 1 && freed == 1 && released[0] == pool[1] + 1);
    CHECK(memcmp(owner, seq, 32) == 0 && owner[32] == 0xde);
    freeze(stream, 0);
    transfer = 2;
    CHECK(put(stream, '?') == -1 && count(stream) == 32);
    CHECK(allocated == 3 && owner == pool[2] + 1 && freed == 2 && released[1] == pool[0] + 1);
    transfer = 0;
    dtor(stream);
    CHECK(freed == 2 && memcmp(owner, seq, 32) == 0 && owner[32] == 0xde);
    CHECK(raw[0] == 0x55 && raw[161] == 0x55);
    release(owner);
    CHECK(freed == 3 && released[2] == pool[2] + 1);
    CHECK(FreeLibrary(dll));
    return 0;
}
int main(void) {
    CHECK(run(L"msvcp80.dll") == 0);
    CHECK(run(L"msvcp90.dll") == 0);
    puts("PASS msvcp_strtransfer");
    return 0;
}
