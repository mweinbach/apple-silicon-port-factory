// Win64 direct imports, virtual transfers, odd guest addresses, the fifth
// constructor argument, by-value fpos, and nested allocator callbacks.
typedef unsigned long DWORD;
typedef unsigned char Byte;
typedef long long Count;
typedef unsigned long long Size;
typedef struct {
    Count off, pos;
    int state, pad;
} Position;
typedef void *(*Delete)(void *, unsigned);
__declspec(dllimport) void *LoadLibraryA(const char *);
__declspec(dllimport) void *GetProcAddress(void *, const char *);
__declspec(dllimport) void *GetStdHandle(DWORD);
__declspec(dllimport) int WriteFile(void *, const void *, DWORD, DWORD *, void *);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(DWORD);
#define REQUIRE(x)                 \
    do {                           \
        if (!(x))                  \
            ExitProcess(__LINE__); \
    } while (0)
#define RESOLVE(R, F, name, ...)                     \
    R (*F)(__VA_ARGS__) = GetProcAddress(dll, name); \
    REQUIRE(F)
#define SB "?$basic_streambuf@DU?$char_traits@D@std@@@std@@"
#define OS "?$basic_ostream@DU?$char_traits@D@std@@@std@@"
#define IOS "?$basic_ios@DU?$char_traits@D@std@@@std@@"
static Byte pool[4][82];
static volatile unsigned allocs, frees, reject;
static Size requested[5];
static void *released[5];
static void *alloc(Size n) {
    REQUIRE(allocs < 5 && n <= 80);
    requested[allocs++] = n;
    if (reject)
        return 0;
    Byte *p = pool[allocs - 1];
    p[0] = 0xad;
    p[n + 1] = 0xda;
    return p + 1;
}
static void release(void *p) {
    REQUIRE(frees < 5);
    released[frees++] = p;
}
static void *load_ptr(const void *p) {
    void *v;
    for (unsigned i = 0; i < sizeof(v); ++i)
        ((Byte *)&v)[i] = ((const Byte *)p)[i];
    return v;
}
static void poison(Byte *p, unsigned n) {
    for (unsigned i = 0; i < n; ++i)
        p[i] = 0xad;
}
static void probe(const char *dllname) {
    void *dll = LoadLibraryA(dllname);
    REQUIRE(dll);
    RESOLVE(void *, ctor, "??0strstreambuf@std@@QEAA@P6APEAX_K@ZP6AXPEAX@Z@Z", void *, void *(*)(Size),
            void (*)(void *));
    RESOLVE(void *, const_ctor, "??0strstreambuf@std@@QEAA@PEBD_J@Z", void *, const char *, Count);
    RESOLVE(void *, external, "??0strstreambuf@std@@QEAA@PEAE_J0@Z", void *, Byte *, Count, Byte *);
    RESOLVE(void, dtor, "??1strstreambuf@std@@UEAA@XZ", void *);
    RESOLVE(void, freeze, "?freeze@strstreambuf@std@@QEAAX_N@Z", void *, Byte);
    RESOLVE(Byte *, data, "?str@strstreambuf@std@@QEAAPEADXZ", void *);
    RESOLVE(Count, count, "?pcount@strstreambuf@std@@QEBA_JXZ", void *);
    RESOLVE(int, pback, "?pbackfail@strstreambuf@std@@MEAAHH@Z", void *, int);
    RESOLVE(Count, write, "?sputn@" SB "QEAA_JPEBD_J@Z", void *, const void *, Count);
    RESOLVE(int, put, "?sputc@" SB "QEAAHD@Z", void *, Byte);
    RESOLVE(int, get, "?sbumpc@" SB "QEAAHXZ", void *);
    RESOLVE(Position *, seek, "?pubseekoff@" SB "QEAA?AV?$fpos@H@2@_JHH@Z", void *, Position *, Count, int,
            int);
    RESOLVE(Position *, pos, "?pubseekpos@" SB "QEAA?AV?$fpos@H@2@V32@H@Z", void *, Position *, Position,
            int);
    void **table = GetProcAddress(dll, "??_7strstreambuf@std@@6B@");
    Byte raw[162], src[32];
    poison(raw, sizeof(raw));
    for (unsigned n = 0; n < sizeof(src); ++n)
        src[n] = 0x80 + n;
    Byte *buf = raw + 1;
    allocs = frees = reject = 0;
    REQUIRE(ctor(buf, alloc, release) == buf);
    REQUIRE(table && load_ptr(buf) == table);
    REQUIRE(write(buf, src, 32) == 32);
    REQUIRE(get(buf) == 0x80 && count(buf) == 32);
    reject = 1;
    REQUIRE(put(buf, 0xc0) == -1 && count(buf) == 32 && frees == 0);
    reject = 0;
    REQUIRE(put(buf, 0xc0) == 0xc0 && count(buf) == 33);
    REQUIRE(allocs == 3 && requested[0] == 32 && requested[1] == 48 && requested[2] == 48);
    REQUIRE(frees == 1 && released[0] == pool[0] + 1 && pool[0][33] == 0xda);
    Byte *out = data(buf);
    REQUIRE(out == pool[2] + 1 && out[0] == 0x80 && out[32] == 0xc0);
    REQUIRE(get(buf) == 0x81 && write(buf, src, 3) == 0);
    freeze(buf, 0);
    REQUIRE(write(buf, src, 3) == 3 && count(buf) == 36);
    Position ret, arg;
    REQUIRE(seek(buf, &ret, -1, 2, 1) == &ret && ret.off + ret.pos == 35);
    REQUIRE(get(buf) == 0x82 && get(buf) == -1);
    REQUIRE(pback(buf, 0xda) == 0xda && get(buf) == 0xda && out[35] == 0xda);
    REQUIRE(seek(buf, &ret, 0, 1, 3) == &ret && ret.off + ret.pos == -1);
    REQUIRE(seek(buf, &ret, 0x100000002LL, 0, 2) == &ret && ret.off + ret.pos == -1);
    arg.off = 3;
    arg.pos = 5;
    arg.state = 23;
    arg.pad = -7;
    REQUIRE(pos(buf, &ret, arg, 3) == &ret && ret.off + ret.pos == 8);
    REQUIRE(count(buf) == 8 && put(buf, 0xf5) == 0xf5 && get(buf) == 0xf5);
    REQUIRE(((Delete)table[0])(buf, 0) == buf);
    REQUIRE(frees == 2 && released[1] == pool[2] + 1 && pool[2][49] == 0xda);
    REQUIRE(ctor(buf, alloc, release) == buf);
    REQUIRE(put(buf, 0x9b) == 0x9b && data(buf) == pool[3] + 1);
    dtor(buf);
    REQUIRE(frees == 2 && pool[3][1] == 0x9b);
    release(pool[3] + 1);
    const char *lit = "abc";
    REQUIRE(const_ctor(buf, lit, 0) == buf);
    REQUIRE(get(buf) == 'a' && pback(buf, 'b') == -1 && pback(buf, 'a') == 'a');
    REQUIRE(data(buf) == (const Byte *)lit && put(buf, 'x') == -1);
    dtor(buf);
    Byte ext[7];
    poison(ext, sizeof(ext));
    REQUIRE(external(buf, ext + 1, 5, ext + 3) == buf);
    REQUIRE(write(buf, src, 6) == 3 && count(buf) == 3);
    REQUIRE(ext[0] == 0xad && ext[1] == 0xad && ext[3] == 0x80 && ext[5] == 0x82 && ext[6] == 0xad);
    dtor(buf);
    REQUIRE(raw[0] == 0xad && raw[161] == 0xad);
}
static void vc6(unsigned both) {
    void *dll = LoadLibraryA("msvcp60.dll");
    REQUIRE(dll);
    RESOLVE(void *, construct,
            both ? "??0strstream@std@@QEAA@PEAD_JH@Z" : "??0ostrstream@std@@QEAA@PEAD_JH@Z", void *, char *,
            Count, int, int);
    RESOLVE(void, destroy, both ? "??1strstream@std@@UEAA@XZ" : "??1ostrstream@std@@UEAA@XZ", void *);
    RESOLVE(void, ios_destroy, "??1" IOS "UEAA@XZ", void *);
    RESOLVE(void *, write, "?write@" OS "QEAAAEAV12@PEBD_J@Z", void *, const char *, Count);
    RESOLVE(int, get, "?sbumpc@" SB "QEAAHXZ", void *);
    RESOLVE(int, state, "?rdstate@ios_base@std@@QEBAHXZ", void *);
    Byte raw[274];
    poison(raw, sizeof(raw));
    Byte *stream = raw + 1, *output = stream + (both ? 16 : 0);
    Byte *ios = stream + (both ? 176 : 160);
    char dest[9] = "abc";
    dest[8] = '!';
    REQUIRE(construct(stream, dest, 8, 8, 1) == stream);
    REQUIRE(((int *)load_ptr(stream))[1] == (both ? 176 : 160));
    REQUIRE(((int *)load_ptr(output))[1] == 160);
    REQUIRE(load_ptr(ios + 72) == output + 8 && !state(ios));
    REQUIRE(write(output, "12345", 5) == output);
    REQUIRE(!state(ios) && dest[2] == 'c' && dest[3] == '1' && dest[7] == '5');
    REQUIRE(write(output, "6", 1) == output && state(ios) == 4 && dest[8] == '!');
    REQUIRE(get(output + 8) == 'a');
    destroy(ios);
    ios_destroy(ios);
    REQUIRE(raw[0] == 0xad && ios[96] == 0xad);
}
void entry(void) {
    probe("msvcp80.dll");
    probe("msvcp90.dll");
    vc6(0);
    vc6(1);
    static const char result[] = "PASS msvcp_strstream\n";
    DWORD written = 0;
    REQUIRE(WriteFile(GetStdHandle((DWORD)-11), result, sizeof(result) - 1, &written, 0));
    ExitProcess(0);
}
