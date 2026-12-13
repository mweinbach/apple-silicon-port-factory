// Win64 basic_ostream<wchar_t> lifecycle, callbacks, positioning and mixed FP ABI.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    int64_t off, pos;
    int wchar;
    uint16_t byte, state;
} Fpos;

static volatile int64_t seen_off, seen_pos;
static volatile int seen_way, seen_mode, seen_wchar;
static volatile unsigned lock_count, unlock_count, sync_count;
static void *volatile seen_buf;

static void __cdecl lock_buffer(void *self) {
    seen_buf = self;
    ++lock_count;
}

static void __cdecl unlock_buffer(void *self) {
    seen_buf = self;
    ++unlock_count;
}

static int __cdecl sync_buffer(void *self) {
    seen_buf = self;
    ++sync_count;
    return 0;
}

static Fpos *__cdecl seek_off(void *self, Fpos *out, int64_t off, int way, int mode) {
    seen_buf = self;
    seen_off = off;
    seen_way = way;
    seen_mode = mode;
    *out = (Fpos){off, 47, 1, 0xa123, 0x5678};
    return out;
}

static Fpos *__cdecl seek_pos(void *self, Fpos *out, Fpos pos, int mode) {
    seen_buf = self;
    seen_pos = pos.pos;
    seen_wchar = pos.wchar;
    seen_mode = mode;
    *out = pos;
    return out;
}

#define BIND(result, local, decorated, ...)                                       \
    result(__cdecl *local)(__VA_ARGS__) = (void *)GetProcAddress(lib, decorated); \
    CHECK(local != NULL)
#define STREAM "?$basic_ostream@_WU?$char_traits@_W@std@@@std@@"
#define BUF "?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@"
#define INSERT "??6" STREAM "QEAAAEAV01@"

static int probe(const WCHAR *name) {
    HMODULE lib = LoadLibraryW(name);
    CHECK(lib != NULL);
    BIND(void *, buf_ctor, "??0" BUF "IEAA@XZ", void *);
    BIND(void, buf_dtor, "??1" BUF "UEAA@XZ", void *);
    BIND(void, setp, "?setp@" BUF "IEAAXPEA_W0@Z", void *, WCHAR *, WCHAR *);
    BIND(WCHAR *, pptr, "?pptr@" BUF "IEBAPEA_WXZ", void *);
    BIND(void *, ctor, "??0" STREAM "QEAA@PEAV?$basic_streambuf@_WU?$char_traits@_W@std@@@1@_N@Z", void *,
         void *, unsigned char, int);
    BIND(void, dtor, "??_D" STREAM "QEAAXXZ", void *);
    BIND(void *, put, "?put@" STREAM "QEAAAEAV12@_W@Z", void *, WCHAR);
    BIND(void *, write_units, "?write@" STREAM "QEAAAEAV12@PEB_W_J@Z", void *, const WCHAR *, int64_t);
    BIND(void *, seekoff, "?seekp@" STREAM "QEAAAEAV12@_JH@Z", void *, int64_t, int);
    BIND(void *, seekpos, "?seekp@" STREAM "QEAAAEAV12@V?$fpos@U_Mbstatet@@@2@@Z", void *, Fpos);
    BIND(Fpos *, tellp, "?tellp@" STREAM "QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", void *, Fpos *);
    BIND(int, flags, "?flags@ios_base@std@@QEAAHH@Z", void *, int);
    BIND(int, state, "?rdstate@ios_base@std@@QEBAHXZ", void *);
    BIND(void *, put_short, INSERT "F@Z", void *, int16_t);
    BIND(void *, put_float, INSERT "M@Z", void *, float);
    BIND(void *, put_double, INSERT "N@Z", void *, double);
    BIND(void *, put_long_double, INSERT "O@Z", void *, double);

    unsigned char buffer[0x68 + 2], object[0x70 + 2];
    void *buf = buffer + 1, *stream = object + 1, *ios = object + 17;
    void *original, *stream_table, *vbtable;
    void *slots[15], **new_table = slots;
    WCHAR output[32] = {0};
    memset(buffer, 0xb4, sizeof(buffer));
    memset(object, 0xaa, sizeof(object));
    CHECK(buf_ctor(buf) == buf);
    setp(buf, output, output + 32);
    memcpy(&original, buf, sizeof(original));
    memcpy(slots, original, sizeof(slots));
    slots[1] = lock_buffer;
    slots[2] = unlock_buffer;
    slots[10] = seek_off;
    slots[11] = seek_pos;
    slots[13] = sync_buffer;
    memcpy(buf, &new_table, sizeof(new_table));
    lock_count = unlock_count = sync_count = 0;
    CHECK(ctor(stream, buf, 0, 1) == stream);
    memcpy(&stream_table, ios, sizeof(stream_table));
    memcpy(&vbtable, stream, sizeof(vbtable));
    CHECK(stream_table == (void *)GetProcAddress(lib, "??_7" STREAM "6B@"));
    CHECK(vbtable == (void *)GetProcAddress(lib, "??_8" STREAM "7B@"));
    CHECK(flags(ios, 0x203) == 0x201);
    CHECK(put(stream, 0x263a) == stream);
    CHECK(write_units(stream, L"A\0B", 3) == stream);
    CHECK(lock_count == 2 && unlock_count == 2 && sync_count == 2 && seen_buf == buf);
    CHECK(output[0] == 0x263a && output[1] == 'A' && output[2] == 0 && output[3] == 'B');
    CHECK(flags(ios, 0x801) == 0x203);
    CHECK(put_short(stream, -1) == stream);
    CHECK(flags(ios, 0x201) == 0x801);
    CHECK(put_float(stream, -2.5f) == stream);
    CHECK(put_double(stream, 1.25) == stream);
    CHECK(put_long_double(stream, 0.5) == stream);
    CHECK(state(ios) == 0);
    static const WCHAR formatted[] = L"ffff-2.51.250.5";
    CHECK(pptr(buf) == output + 4 + (sizeof(formatted) / sizeof(WCHAR) - 1));
    CHECK(memcmp(output + 4, formatted, sizeof(formatted)) == 0);
    Fpos p = {0};
    const int64_t displacement = -(INT64_C(1) << 42) + 3;
    CHECK(seekoff(stream, displacement, 2) == stream);
    CHECK(seen_off == displacement && seen_way == 2 && seen_mode == 2 && seen_buf == buf);
    CHECK(tellp(stream, &p) == &p);
    CHECK(p.off == 0 && p.pos == 47 && p.byte == 0xa123 && p.state == 0x5678);
    CHECK(seen_off == 0 && seen_way == 1 && seen_mode == 2);
    p.pos = INT64_C(0x100000001);
    p.wchar = 0x5874;
    CHECK(seekpos(stream, p) == stream && state(ios) == 0);
    CHECK(seen_pos == p.pos && seen_wchar == p.wchar && seen_mode == 2);
    p = (Fpos){-1, 0, 0, 0, 0};
    CHECK(seekpos(stream, p) == stream && state(ios) == 2);
    CHECK(tellp(stream, &p) == &p && p.off == -1 && p.pos == 0);
    dtor(stream);
    memcpy(buf, &original, sizeof(original));
    buf_dtor(buf);
    CHECK(buffer[0] == 0xb4 && buffer[0x69] == 0xb4);
    CHECK(object[0] == 0xaa && object[0x71] == 0xaa);
    CHECK(FreeLibrary(lib));
    return 0;
}

int main(void) {
    CHECK(probe(L"msvcp140.dll") == 0);
    CHECK(probe(L"msvcp_win.dll") == 0);
    puts("PASS msvcp_ostream");
    return 0;
}
