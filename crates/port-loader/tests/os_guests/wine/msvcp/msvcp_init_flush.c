// The final initializer release flushes the current stream pointers in order.
// A sync callback may rebind a later _Ptr_* cell or make a cell null.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(result, local, decorated, ...)                                       \
    result(__cdecl *local)(__VA_ARGS__) = (void *)GetProcAddress(dll, decorated); \
    CHECK(local != NULL)
#define TEMPLATE(NAME, TAG) "?$basic_" NAME "@" TAG "U?$char_traits@" TAG "@std@@"
#define OS(TAG) TEMPLATE("ostream", TAG) "@std@@"
#define SB(TAG) TEMPLATE("streambuf", TAG) "@std@@"
#define PTR(NAME, TAG) "?_Ptr_" NAME "@std@@3PEAV" TEMPLATE("ostream", TAG) "@1@EA"
#define CLASS(PFX, TAG)                                                                                 \
    {                                                                                                   \
        "??0" SB(TAG) "IEAA@XZ", "??1" SB(TAG) "UEAA@XZ",                                               \
            "??0" OS(TAG) "QEAA@PEAV" TEMPLATE("streambuf", TAG) "@1@_N@Z", "??_D" OS(TAG) "QEAAXXZ", { \
            PTR(PFX "cout", TAG), PTR(PFX "cerr", TAG), PTR(PFX "clog", TAG)                            \
        }                                                                                               \
    }
static const struct {
    const char *make_buf, *free_buf, *make_stream, *free_stream;
    const char *cell[3];
} classes[] = {CLASS("", "D"), CLASS("w", "_W")};
static unsigned char buffers[4][106], streams[4][114];
static void *volatile *next_cell;
static void *replacement;
static volatile int calls;
static int seen[8];

static int __cdecl sync_output(void *buf) {
    int index = 0;
    for (; index < 4; ++index)
        if (buf == buffers[index] + 1)
            break;
    if (calls < 8)
        seen[calls] = index;
    if (calls++ == 0 && next_cell)
        *next_cell = replacement;
    return 0;
}

static int probe(const WCHAR *name, int wide) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll);
    BIND(void *, make_buf, classes[wide].make_buf, void *);
    BIND(void, free_buf, classes[wide].free_buf, void *);
    BIND(void *, make_stream, classes[wide].make_stream, void *, void *, unsigned char, int);
    BIND(void, free_stream, classes[wide].free_stream, void *);
    BIND(void *, init, wide ? "??0_Winit@std@@QEAA@XZ" : "??0Init@ios_base@std@@QEAA@XZ", void *);
    BIND(void, fini, wide ? "??1_Winit@std@@QEAA@XZ" : "??1Init@ios_base@std@@QEAA@XZ", void *);
    volatile int *count = (void *)GetProcAddress(dll, wide ? "?_Init_cnt@_Winit@std@@0HA"
                                                           : "?_Init_cnt@Init@ios_base@std@@0HA");
    CHECK(count);
    int saved_count = *count;
    void *volatile *cells[3];
    void *saved[3], **base_table[4];
    void *table[15];
    memset(buffers, 0xcd, sizeof(buffers));
    memset(streams, 0xad, sizeof(streams));
    for (unsigned i = 0; i < 4; ++i) {
        void *buf = buffers[i] + 1, *stream = streams[i] + 1;
        CHECK(make_buf(buf) == buf);
        memcpy(&base_table[i], buf, sizeof(void *));
        CHECK(base_table[i]);
        if (!i) {
            memcpy(table, base_table[i], sizeof(table));
            table[13] = (void *)sync_output;
        }
        void **vt = table;
        memcpy(buf, &vt, sizeof(vt));
        CHECK(make_stream(stream, buf, 0, 1) == stream);
    }
    for (unsigned i = 0; i < 3; ++i) {
        cells[i] = (void *)GetProcAddress(dll, classes[wide].cell[i]);
        CHECK(cells[i]);
        saved[i] = *cells[i];
    }
    const unsigned first = wide ? 0 : 1, second = wide ? 1 : 2, third = wide ? 2 : 0;
    *count = -1;
    int ok = 1;
    for (int rebind = 0; rebind < 2; ++rebind) {
        for (unsigned i = 0; i < 3; ++i)
            *cells[i] = streams[i] + 1;
        next_cell = cells[second];
        replacement = rebind ? streams[3] + 1 : NULL;
        calls = 0;
        unsigned char a = 0x12, b = 0x34;
        ok &= init(&a) == &a && init(&b) == &b && *count == 2;
        fini(&b);
        ok &= *count == 1 && !calls;
        fini(&a);
        ok &= *count == 0 && calls == (2 + rebind);
        ok &= seen[0] == (int)first && seen[1 + rebind] == (int)third;
        if (rebind)
            ok &= seen[1] == 3;
        ok &= a == 0x12 && b == 0x34;
    }
    next_cell = NULL;
    for (unsigned i = 0; i < 3; ++i)
        *cells[i] = saved[i];
    *count = saved_count;
    for (unsigned i = 0; i < 4; ++i) {
        free_stream(streams[i] + 1);
        memcpy(buffers[i] + 1, &base_table[i], sizeof(void *));
        free_buf(buffers[i] + 1);
        CHECK(streams[i][0] == 0xad && streams[i][113] == 0xad);
        CHECK(buffers[i][0] == 0xcd && buffers[i][105] == 0xcd);
    }
    CHECK(ok);
    CHECK(FreeLibrary(dll));
    return 0;
}
int main(void) {
    for (int wide = 0; wide <= 1; ++wide) {
        CHECK(probe(L"msvcp140.dll", wide) == 0);
        CHECK(probe(L"msvcp_win.dll", wide) == 0);
    }
    puts("PASS msvcp_init_flush");
    return 0;
}
