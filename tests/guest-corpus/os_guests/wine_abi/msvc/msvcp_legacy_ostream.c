// Freestanding x64 MSVC guest. Exercise XMM1, virtual-base layout and
// the VC6 fifth constructor argument, including unaligned guest objects.
typedef unsigned long DWORD;
typedef unsigned char Byte;
typedef long long Count;
__declspec(dllimport) void *LoadLibraryA(const char *);
__declspec(dllimport) void *GetProcAddress(void *, const char *);
__declspec(dllimport) void *GetStdHandle(DWORD);
__declspec(dllimport) int WriteFile(void *, const void *, DWORD, DWORD *, void *);
__declspec(dllimport) __declspec(noreturn) void ExitProcess(DWORD);
int _fltused;
#define REQUIRE(x)                 \
    do {                           \
        if (!(x))                  \
            ExitProcess(__LINE__); \
    } while (0)
#define RESOLVE(R, F, name, ...)                     \
    R (*F)(__VA_ARGS__) = GetProcAddress(dll, name); \
    REQUIRE(F)

#define TEMPLATE(K, T) "?$basic_" K "@" T "U?$char_traits@" T "@std@@"
#define OUTPUT(T) TEMPLATE("ostream", T) "@std@@"
#define BUFFER(T) TEMPLATE("streambuf", T) "@std@@"
#define IOS(T) TEMPLATE("ios", T) "@std@@"
#define COMPLEX(T, F) "YAAEAV" TEMPLATE("ostream", T) "@0@AEAV10@AEBV?$complex@" F "@0@@Z"
#define VC6(T, F) "??$?6" T "U?$char_traits@" T "@std@@" F "@std@@" COMPLEX(T, F)
#define VC8(T, F) "??$?6" F T "U?$char_traits@" T "@std@@@std@@" COMPLEX(T, F)
#define NAMES(T, W)                                                                                     \
    {                                                                                                   \
        W, "??0" BUFFER(T) "IEAA@XZ", "??1" BUFFER(T) "UEAA@XZ", "?setp@" BUFFER(T) "IEAAXPEA" T "0@Z", \
            "??0" OUTPUT(T) "QEAA@PEAV" TEMPLATE("streambuf", T) "@1@_N1@Z",                            \
            "??0" OUTPUT(T) "QEAA@PEAV" TEMPLATE("streambuf", T) "@1@_N@Z", "??_D" OUTPUT(T) "QEAAXXZ", \
            "?fill@" IOS(T) "QEAA" T T "@Z", "??6" OUTPUT(T) "QEAAAEAV01@M@Z",                          \
            "??6" OUTPUT(T) "QEAAAEAV01@N@Z", "??6" OUTPUT(T) "QEAAAEAV01@O@Z",                         \
            {VC6(T, "M"), VC6(T, "N"), VC6(T, "O")},                                                    \
            {"??6std@@" COMPLEX(T, "M"), "??6std@@" COMPLEX(T, "N"), "??6std@@" COMPLEX(T, "O")}, {     \
            VC8(T, "M"), VC8(T, "N"), VC8(T, "O")                                                       \
        }                                                                                               \
    }

static const struct names {
    int unit;
    const char *make_buf, *free_buf, *setp;
    const char *make_v6, *make, *free_stream, *fill;
    const char *fp32, *fp64, *fp80;
    const char *complex6[3], *complex6_alias[3], *complex8[3];
} types[] = {NAMES("D", 1), NAMES("G", 2), NAMES("_W", 2)};

static void *expected_stream;
static int erase_count;
static void on_erase(int event, void *ios, int index) {
    REQUIRE(event == 0 && ios == expected_stream && index == 37);
    ++erase_count;
}
static void copy(Byte *dst, const void *src, unsigned n) {
    const Byte *p = src;
    for (unsigned i = 0; i < n; ++i)
        dst[i] = p[i];
}
static void check(const Byte *p, int unit, const char *s) {
    REQUIRE(p[-1] == 0xad);
    while (*s) {
        REQUIRE(*p == *s++);
        if (unit == 2)
            REQUIRE(p[1] == 0);
        p += unit;
    }
    REQUIRE(*p == 0xad);
}
static void poison(Byte *p, unsigned n) {
    for (unsigned i = 0; i < n; ++i)
        p[i] = 0xad;
}

static void test(void *dll, unsigned v, const struct names *s) {
    RESOLVE(void *, construct_buf, s->make_buf, void *);
    RESOLVE(void, free_buf, s->free_buf, void *);
    RESOLVE(void, setp, s->setp, void *, void *, void *);
    RESOLVE(void, destroy, s->free_stream, void *);
    RESOLVE(void *, f32, s->fp32, void *, float);
    RESOLVE(void *, f64, s->fp64, void *, double);
    RESOLVE(void *, ld, s->fp80, void *, long double);
    RESOLVE(int, state, "?rdstate@ios_base@std@@QEBAHXZ", void *);
    RESOLVE(Count, width, "?width@ios_base@std@@QEAA_J_J@Z", void *, Count);
    RESOLVE(void, add, v == 60 ? "?_Addstd@ios_base@std@@IEAAXXZ" : "?_Addstd@ios_base@std@@SAXPEAV12@@Z",
            void *);
    RESOLVE(void, observe, "?register_callback@ios_base@std@@QEAAXP6AXW4event@12@AEAV12@H@ZH@Z", void *,
            void (*)(int, void *, int), int);
    Byte raw[114], stream[114], result[34];
    poison(raw, sizeof(raw));
    poison(stream, sizeof(stream));
    poison(result, sizeof(result));
    Byte *this = stream + 1, *ios = this + (v < 110 ? 8 : 16);
    Byte *start = result + 1, *buf = raw + 1;
    REQUIRE(construct_buf(buf) == buf);
    setp(buf, start, start + 16 * s->unit);
    if (v == 60) {
        RESOLVE(void *, create, s->make_v6, void *, void *, Byte, Byte, int);
        REQUIRE(create(this, buf, 0, 1, 1) == this);
    } else {
        RESOLVE(void *, create, s->make, void *, void *, Byte, int);
        REQUIRE(create(this, buf, 0, 1) == this);
    }
    REQUIRE(state(ios) == 0);
    REQUIRE(f32(this, -2.5f) == this);
    REQUIRE(f64(this, 3.25) == this);
    REQUIRE(ld(this, 4.5L) == this);
    REQUIRE(state(ios) == 0);
    check(start, s->unit, "-2.53.254.5");
    if (v <= 90) {
        if (s->unit == 1) {
            RESOLVE(Byte, fill, s->fill, void *, Byte);
            REQUIRE(fill(ios, '#') == ' ');
        } else {
            RESOLVE(unsigned short, fill, s->fill, void *, unsigned short);
            REQUIRE(fill(ios, '#') == ' ');
        }
        static const float f[] = {1.25f, -2.5f};
        static const double d[] = {1.25, -2.5};
        Byte value[18];
        for (int i = 0; i < (v == 60 ? 6 : 3); ++i) {
            const char *name = v != 60 ? s->complex8[i] : i < 3 ? s->complex6[i] : s->complex6_alias[i - 3];
            RESOLVE(void *, print, name, void *, const void *);
            poison(result, sizeof(result));
            poison(value, sizeof(value));
            if (i % 3 == 0)
                copy(value + 1, f, sizeof(f));
            else
                copy(value + 1, d, sizeof(d));
            setp(buf, start, start + 16 * s->unit);
            REQUIRE(width(ios, 14) == 0);
            REQUIRE(print(this, value + 1) == this);
            REQUIRE(state(ios) == 0 && width(ios, 0) == 0);
            check(start, s->unit, "###(1.25,-2.5)");
            REQUIRE(value[0] == 0xad && value[17] == 0xad);
        }
    }

    // No room for a fourth output unit. A failed formatted insertion
    // preserves the first three and marks badbit on this exact base.
    poison(result, sizeof(result));
    setp(buf, start, start + 3 * s->unit);
    REQUIRE(f64(this, 12345.5) == this);
    REQUIRE(state(ios) == 4);
    check(start, s->unit, "123");
    expected_stream = ios;
    erase_count = 0;
    observe(ios, on_erase, 37);
    add(ios);
    add(ios);
    destroy(this);
    REQUIRE(erase_count == 0);
    destroy(this);
    REQUIRE(erase_count == 1);
    free_buf(buf);
    REQUIRE(stream[0] == 0xad && stream[v < 110 ? 105 : 113] == 0xad);
    REQUIRE(raw[0] == 0xad && raw[v == 60 || v >= 110 ? 105 : 113] == 0xad);
}
static void probe(const char *name, unsigned v) {
    void *dll = LoadLibraryA(name);
    REQUIRE(dll);
    for (int i = 0; i < (v == 60 ? 2 : 3); ++i)
        test(dll, v, &types[i]);
}
void entry(void) {
    probe("msvcp60.dll", 60);
    probe("msvcp80.dll", 80);
    probe("msvcp90.dll", 90);
    probe("msvcp100.dll", 100);
    probe("msvcp110.dll", 110);
    probe("msvcp120.dll", 120);
    static const char result[] = "PASS msvcp_legacy_ostream\n";
    DWORD written = 0;
    REQUIRE(WriteFile(GetStdHandle((DWORD)-11), result, sizeof(result) - 1, &written, 0));
    ExitProcess(0);
}
