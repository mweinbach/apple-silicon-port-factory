// Versioned static iostream ABI, active virtual callbacks and data imports.
#undef _WIN32_WINNT
#include "check.h"

#define CLASS(T, C) "?$basic_" C "@" T "U?$char_traits@" T "@std@@"
#define DATA(T, P, N, C) "?" P N "@std@@3V" CLASS(T, C) "@1@A"
#define CELL(T, P, N, C) "?_Ptr_" P N "@std@@3PEAV" CLASS(T, C) "@1@EA"
#define STREAM(T, C) CLASS(T, C) "@std@@"
#define RESOLVE(T, N, M, ...)                                   \
    T(WINAPI *N)(__VA_ARGS__) = (void *)GetProcAddress(dll, M); \
    CHECK(N != NULL)
#define GROUP(T, P, W)                                                                            \
    {W,                                                                                           \
     {DATA(T, P, "cin", "istream"), DATA(T, P, "cout", "ostream"), DATA(T, P, "cerr", "ostream"), \
      DATA(T, P, "clog", "ostream")},                                                             \
     {CELL(T, P, "cin", "istream"), CELL(T, P, "cout", "ostream"), CELL(T, P, "cerr", "ostream"), \
      CELL(T, P, "clog", "ostream")},                                                             \
     "??0" STREAM(T, "streambuf") "IEAA@XZ",                                                      \
     "??1" STREAM(T, "streambuf") "UEAA@XZ",                                                      \
     "?setp@" STREAM(T, "streambuf") "IEAAXPEA" T "0@Z",                                          \
     "?setg@" STREAM(T, "streambuf") "IEAAXPEA" T "00@Z",                                         \
     "?write@" STREAM(T, "ostream") "QEAAAEAV12@PEB" T "_J@Z",                                    \
     "?read@" STREAM(T, "istream") "QEAAAEAV12@PEA" T "_J@Z",                                     \
     "?flush@" STREAM(T, "ostream") "QEAAAEAV12@XZ",                                              \
     "?rdbuf@" STREAM(T, "ios") "QEAAPEAV" CLASS(T, "streambuf") "@2@PEAV32@@Z",                  \
     "?rdbuf@" STREAM(T, "ios") "QEBAPEAV" CLASS(T, "streambuf") "@2@XZ"}

static const struct group {
    int width;
    const char *object[4], *pointer[4];
    const char *create, *destroy, *setp, *setg, *write, *read, *flush, *attach, *buffer;
} groups[] = {GROUP("D", "", 1), GROUP("G", "w", 2), GROUP("_W", "w", 2)};

static void *ptr(void *where) {
    void *result;
    memcpy(&result, where, sizeof result);
    return result;
}

static int integer(void *where) {
    int result;
    memcpy(&result, where, sizeof result);
    return result;
}

static void *(WINAPI *get_file)(unsigned);
static void *expected_buffer;
static volatile int flushes;
static int WINAPI sync_callback(void *self) {
    if (self != expected_buffer)
        return -1;
    ++flushes;
    return 0;
}

static void *seen[8][3][4];
static int check_group(HMODULE dll, int row, int version, unsigned k) {
    const struct group *g = &groups[k];
    RESOLVE(void *, create, g->create, void *);
    RESOLVE(void, destroy, g->destroy, void *);
    RESOLVE(void, setp, g->setp, void *, void *, void *);
    RESOLVE(void, setg, g->setg, void *, void *, void *, void *);
    RESOLVE(void *, write_bytes, g->write, void *, const void *, int64_t);
    RESOLVE(void *, read_bytes, g->read, void *, void *, int64_t);
    RESOLVE(void *, flush, g->flush, void *);
    RESOLVE(void *, attach, g->attach, void *, void *);
    RESOLVE(void *, buffer, g->buffer, void *);

    BYTE *ios[4], *filebuf[4];
    void **stream = seen[row][k];
    int slots = version == 60 ? 13 : version < 100 ? 14 : 15;
    for (int i = 0; i < 4; ++i) {
        stream[i] = (void *)GetProcAddress(dll, g->object[i]);
        CHECK(stream[i] != NULL);
        if (row == 7)
            CHECK(stream[i] == seen[6][k][i]);
        else if (row > 0)
            CHECK(stream[i] != seen[row - 1][k][i]);
        if (k)
            CHECK(stream[i] != seen[row][k - 1][i]);
        if (version != 60) {
            void *cell = (void *)GetProcAddress(dll, g->pointer[i]);
            CHECK(cell && ptr(cell) == stream[i]);
        }
    }
    for (int i = 0; i < 4; ++i) {
        const int *vb = ptr(stream[i]);
        CHECK(vb && !vb[0] && vb[1] == (version < 110 ? 8 : 16) + (i ? 0 : 8));
        ios[i] = (BYTE *)stream[i] + vb[1];
        CHECK(ptr(ios[i]) && ptr(ptr(ios[i])));
        CHECK(integer(ios[i] + (version == 60 ? 8 : 16)) == 0);
        CHECK(integer(ios[i] + (version == 60 ? 16 : 24)) == (i == 2 ? 0x203 : 0x201));
        CHECK(ptr(ios[i] + 80) == (i == 0 || i == 2 ? stream[1] : NULL));
        filebuf[i] = buffer(ios[i]);
        CHECK(filebuf[i] && ptr(ios[i] + 72) == filebuf[i]);
        CHECK(ptr(filebuf[i] + (version == 60    ? 144
                                : version <= 100 ? 136
                                                 : 128)) == get_file(i > 1 ? 2 : i));
        for (int j = 0; j < i; ++j)
            CHECK(filebuf[j] != filebuf[i]);
        void **table = ptr(filebuf[i]);
        CHECK(table && table[0] && table[slots - 5]);
        void *(WINAPI * seek)(void *, void *, int64_t, int, int) = table[slots - 5];
        BYTE raw[26];
        memset(raw, 0xcc, sizeof raw);
        CHECK(seek(filebuf[i], raw + 1, INT64_C(0x200000001), 9, 0) == raw + 1);
        CHECK(raw[0] == 0xcc && raw[25] == 0xcc);
        int64_t pos[3];
        memcpy(pos, raw + 1, sizeof pos);
        CHECK(pos[0] == -1 && pos[1] == 0 && pos[2] == 0);
    }

    BYTE store[114], data[16], dst[10], src[10] = {0};
    const int bytes = 3 * g->width;
    memset(store, 0xcc, sizeof store);
    memset(data, 0xcc, sizeof data);
    memset(dst, 0xcc, sizeof dst);
    for (int i = 0; i < 3; ++i)
        src[1 + i * g->width] = "abc"[i];
    BYTE *tmp = store + 1;
    CHECK(create(tmp) == tmp);
    setg(tmp, src + 1, src + 1, src + 1 + bytes);
    setp(tmp, data + 1, data + 1 + bytes);
    void **saved = ptr(tmp), *callbacks[15];
    memcpy(callbacks, saved, slots * sizeof(void *));
    callbacks[slots - 2] = (void *)sync_callback;
    void **redirect = callbacks;
    memcpy(tmp, &redirect, sizeof redirect);
    expected_buffer = tmp;
    flushes = 0;
    CHECK(attach(ios[1], tmp) == filebuf[1]);
    CHECK(attach(ios[0], tmp) == filebuf[0]);
    CHECK(write_bytes(stream[1], src + 1, 3) == stream[1]);
    CHECK(!memcmp(data + 1, src + 1, bytes) && data[0] == 0xcc && data[1 + bytes] == 0xcc);
    CHECK(flush(stream[1]) == stream[1]);
    CHECK(flushes == 1);
    CHECK(read_bytes(stream[0], dst + 1, 3) == stream[0]);
    CHECK(!memcmp(dst + 1, src + 1, bytes) && dst[0] == 0xcc && dst[1 + bytes] == 0xcc);
    CHECK(flushes >= 2);
    CHECK(attach(ios[0], filebuf[0]) == tmp);
    CHECK(attach(ios[1], filebuf[1]) == tmp);
    memcpy(tmp, &saved, sizeof saved);
    destroy(tmp);
    CHECK(store[0] == 0xcc && store[113] == 0xcc);
    return 0;
}

int main(void) {
    static const char *names[] = {"msvcp60.dll",  "msvcp80.dll",  "msvcp90.dll",  "msvcp100.dll",
                                  "msvcp110.dll", "msvcp120.dll", "msvcp140.dll", "msvcp_win.dll"};
    static const int versions[] = {60, 80, 90, 100, 110, 120, 140, 140};
    HMODULE crt = LoadLibraryA("ucrtbase.dll");
    CHECK(crt != NULL);
    get_file = (void *)GetProcAddress(crt, "__acrt_iob_func");
    CHECK(get_file != NULL);
    for (int i = 0; i < 8; ++i) {
        HMODULE dll = LoadLibraryA(names[i]);
        CHECK(dll != NULL);
        for (unsigned k = 0; k < (i ? 3u : 2u); ++k) {
            if (check_group(dll, i, versions[i], k)) {
                fprintf(stderr, "%s group %u failed\n", names[i], k);
                return 1;
            }
        }
    }
    puts("msvcp_standard ok");
    puts("PASS msvcp_standard");
    return 0;
}
