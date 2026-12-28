// Pre-VC11 ios_base copy construction aliases the old slots and leaves
// declaration order and event dispatch distinct from copyfmt assignment.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(result, local, decorated, ...)                                       \
    result(__cdecl *local)(__VA_ARGS__) = (void *)GetProcAddress(dll, decorated); \
    CHECK(local != NULL)

static volatile unsigned events, bad;
static unsigned char observed[16];
static void *(__cdecl *copy_base)(void *, const void *);
static void *capture[2];
static void __cdecl record(int event, void *object, int index) {
    if (!object || (index != 17 && index != 18 && index != 19) || events >= sizeof(observed)) {
        ++bad;
        return;
    }
    observed[events++] = (unsigned char)(event * 20 + index);
    if (capture[event != 0]) {
        void *dst = capture[event != 0];
        capture[event != 0] = NULL;
        if (copy_base(dst, object) != dst)
            ++bad;
    }
}
static int probe(const WCHAR *name, int original_first) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll != NULL);
    BIND(void *, ctor, "??0ios_base@std@@IEAA@XZ", void *);
    BIND(void *, copy, "??0ios_base@std@@QEAA@AEBV01@@Z", void *, const void *);
    BIND(void, init, "?_Init@ios_base@std@@IEAAXXZ", void *);
    BIND(void, tidy, "?_Tidy@ios_base@std@@AEAAXXZ", void *);
    BIND(void, dtor, "??1ios_base@std@@UEAA@XZ", void *);
    BIND(void *, copyfmt, "?copyfmt@ios_base@std@@QEAAAEAV12@AEBV12@@Z", void *, const void *);
    BIND(int64_t, setwidth, "?width@ios_base@std@@QEAA_J_J@Z", void *, int64_t);
    BIND(int64_t, width, "?width@ios_base@std@@QEBA_JXZ", const void *);
    BIND(LONG *, word, "?iword@ios_base@std@@QEAAAEAJH@Z", void *, int);
    BIND(void **, pointer, "?pword@ios_base@std@@QEAAAEAPEAXH@Z", void *, int);
    BIND(void, reg, "?register_callback@ios_base@std@@QEAAXP6AXW4event@12@AEAV12@H@ZH@Z", void *,
         void(__cdecl *)(int, void *, int), int);
    unsigned char raw[3][74];
    memset(raw, 0xaf, sizeof(raw));
    void *a = raw[0] + 1, *b = raw[1] + 1, *c = raw[2] + 1;
    events = bad = 0;
    CHECK(ctor(a) == a);
    init(a);
    CHECK(setwidth(a, INT64_C(0x200000042)) == 0);
    reg(a, record, 17);
    LONG *shared = word(a, 42);
    CHECK(shared && *shared == 0);
    *shared = 18;
    CHECK(copy(b, a) == b && word(b, 42) == shared && width(b) == INT64_C(0x200000042));
    *word(b, 42) = 23;
    CHECK(*word(a, 42) == 23);
    reg(b, record, 18);
    *pointer(b, 7) = a;
    CHECK(copy(c, b) == c && events == 0);
    if (original_first)
        dtor(a);
    tidy(b);
    dtor(b);
    CHECK(word(c, 42) == shared && *word(c, 42) == 23);
    CHECK(*pointer(c, 7) == a);
    dtor(c);
    if (!original_first) {
        CHECK(*word(a, 42) == 23);
        dtor(a);
    }
    CHECK(!bad && events == 5);
    const unsigned char first[] = {17, 18, 17, 18, 17}, last[] = {18, 17, 18, 17, 17};
    CHECK(!memcmp(observed, original_first ? first : last, 5));
    for (int i = 0; i < 3; ++i)
        CHECK(raw[i][0] == 0xaf && raw[i][73] == 0xaf);
    events = 0;
    CHECK(ctor(a) == a);
    init(a);
    reg(a, record, 17);
    *word(a, 2) = 300;
    CHECK(copy(b, a) == b && word(a, 2) == word(b, 2));
    CHECK(copyfmt(b, a) == b && word(a, 2) != word(b, 2));
    CHECK(events == 2 && observed[0] == 17 && observed[1] == 57);
    *word(a, 2) = 301;
    dtor(a);
    CHECK(*word(b, 2) == 300);
    dtor(b);
    CHECK(!bad && events == 4);
    // Nested guest callbacks copy both old and new lists while replacing
    // a derived output stream's formatting. All copies outlive the stream.
    BIND(void, destroy_stream, "??_D?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAAXXZ", void *);
    const char *ctor_base = "??0?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$"
                            "char_traits@D@std@@@1@_N@Z";
    const char *ctor60 = "??0?$basic_ostream@DU?$char_traits@D@std@@@std@@QEAA@PEAV?$basic_streambuf@DU?$"
                         "char_traits@D@std@@@1@_N1@Z";
    unsigned char stream_bytes[106];
    memset(stream_bytes, 0xb9, sizeof(stream_bytes));
    unsigned char *stream = stream_bytes + 1, *base = stream + 8;
    if (name[5] == L'6') {
        BIND(void *, create, ctor60, void *, void *, unsigned char, unsigned char, int);
        CHECK(create(stream, NULL, 0, 1, 1) == stream);
    } else {
        BIND(void *, create, ctor_base, void *, void *, unsigned char, int);
        CHECK(create(stream, NULL, 0, 1) == stream);
    }
    unsigned char *left = HeapAlloc(GetProcessHeap(), 0, 74), *right = HeapAlloc(GetProcessHeap(), 0, 74);
    CHECK(left && right && left != right);
    memset(left, 0xa9, 74);
    memset(right, 0xc7, 74);
    b = left + 1;
    c = right + 1;
    events = 0;
    CHECK(ctor(a) == a);
    init(a);
    reg(a, record, 17);
    reg(base, record, 18);
    *word(a, 17) = 101;
    *word(base, 17) = 202;
    LONG *prior = word(base, 17);
    copy_base = copy;
    capture[0] = b;
    capture[1] = c;
    CHECK(copyfmt(base, a) == base && !bad && !capture[0] && !capture[1]);
    CHECK(word(b, 17) == prior && word(c, 17) == word(base, 17));
    CHECK(word(c, 17) != word(a, 17) && word(b, 17) != word(c, 17));
    reg(base, record, 19);
    *word(base, 19) = 19;
    destroy_stream(stream);
    dtor(a);
    CHECK(*word(b, 17) == 202 && *word(c, 17) == 101);
    dtor(b);
    dtor(c);
    const unsigned char sequence[] = {18, 57, 19, 17, 17, 18, 17};
    CHECK(!bad && events == 7 && !memcmp(observed, sequence, 7));
    CHECK(stream_bytes[0] == 0xb9 && stream_bytes[105] == 0xb9);
    CHECK(left[0] == 0xa9 && left[73] == 0xa9 && right[0] == 0xc7 && right[73] == 0xc7);
    CHECK(HeapFree(GetProcessHeap(), 0, left));
    CHECK(HeapFree(GetProcessHeap(), 0, right));
    CHECK(FreeLibrary(dll));
    return 0;
}
int main(void) {
    for (int i = 0; i < 2; ++i) {
        CHECK(probe(L"msvcp60.dll", i) == 0);
        CHECK(probe(L"msvcp80.dll", i) == 0);
        CHECK(probe(L"msvcp90.dll", i) == 0);
        CHECK(probe(L"msvcp100.dll", i) == 0);
    }
    puts("PASS msvcp_ios_copy");
    return 0;
}
