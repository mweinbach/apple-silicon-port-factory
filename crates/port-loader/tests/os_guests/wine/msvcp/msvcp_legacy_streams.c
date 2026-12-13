// PE x64 probe for VC6 through VC12 input and output stream layouts.
// VC6/8/9 also expose stringstreams with DLL-owned string storage.
#undef _WIN32_WINNT
#include "check.h"

#define STREAM(T, CLASS) "?$basic_" CLASS "@" T "U?$char_traits@" T "@std@@"
#define BUFFER(T) STREAM(T, "streambuf") "@std@@"
#define INPUT(T) STREAM(T, "istream") "@std@@"
#define OUTPUT(T) STREAM(T, "ostream") "@std@@"
#define ALLOC(T, CLASS) STREAM(T, CLASS) "V?$allocator@" T "@2@@"
#define SSTREAM(T) ALLOC(T, "stringstream") "std@@"
#define STRING(T) ALLOC(T, "string") "std@@"
#define RESOLVE(RET, VAR, NAME, ...)                                   \
    RET(WINAPI *VAR)(__VA_ARGS__) = (void *)GetProcAddress(dll, NAME); \
    CHECK(VAR != NULL)

struct names {
    int width;
    const char *buf_ctor, *buf_dtor, *setg, *setp, *sputn, *seek6, *seek, *checked;
    const char *in_ctor, *in_dtor, *out_ctor6, *out_ctor, *out_dtor;
    const char *read, *get_int, *put_int, *count;
    const char *create, *copy_str, *destroy, *buffer, *str;
    const char *c_str, *size, *free_str;
};

#define NAMES(T, W)                                                 \
    {W,                                                             \
     "??0" BUFFER(T) "IEAA@XZ",                                     \
     "??1" BUFFER(T) "UEAA@XZ",                                     \
     "?setg@" BUFFER(T) "IEAAXPEA" T "00@Z",                        \
     "?setp@" BUFFER(T) "IEAAXPEA" T "0@Z",                         \
     "?sputn@" BUFFER(T) "QEAA_JPEB" T "_J@Z",                      \
     "?pubseekoff@" BUFFER(T) "QEAA?AV?$fpos@H@2@_JFF@Z",           \
     "?pubseekoff@" BUFFER(T) "QEAA?AV?$fpos@H@2@_JHH@Z",           \
     "?_Read_s@" INPUT(T) "QEAAAEAV12@PEA" T "_K_J@Z",              \
     "??0" INPUT(T) "QEAA@PEAV" STREAM(T, "streambuf") "@1@_N@Z",   \
     "??_D" INPUT(T) "QEAAXXZ",                                     \
     "??0" OUTPUT(T) "QEAA@PEAV" STREAM(T, "streambuf") "@1@_N1@Z", \
     "??0" OUTPUT(T) "QEAA@PEAV" STREAM(T, "streambuf") "@1@_N@Z",  \
     "??_D" OUTPUT(T) "QEAAXXZ",                                    \
     "?read@" INPUT(T) "QEAAAEAV12@PEA" T "_J@Z",                   \
     "??5" INPUT(T) "QEAAAEAV01@AEAH@Z",                            \
     "??6" OUTPUT(T) "QEAAAEAV01@H@Z",                              \
     "?gcount@" INPUT(T) "QEBA_JXZ",                                \
     "??_F" SSTREAM(T) "QEAAXXZ",                                   \
     "??0" SSTREAM(T) "QEAA@AEBV" ALLOC(T, "string") "1@H@Z",       \
     "??_D" SSTREAM(T) "QEAAXXZ",                                   \
     "?rdbuf@" SSTREAM(T) "QEBAPEAV" ALLOC(T, "stringbuf") "2@XZ",  \
     "?str@" SSTREAM(T) "QEBA?AV" ALLOC(T, "string") "2@XZ",        \
     "?c_str@" STRING(T) "QEBAPEB" T "XZ",                          \
     "?size@" STRING(T) "QEBA_KXZ",                                 \
     "??1" STRING(T) "QEAA@XZ"}

static const struct names types[] = {NAMES("D", 1), NAMES("G", 2), NAMES("_W", 2)};

static void *WINAPI seek_to(void *buf, void *out, int64_t off, int way, int mode) {
    (void)buf;
    int64_t value[3] = {off, way, mode};
    memcpy(out, value, sizeof(value));
    return out;
}

static void *(WINAPI *nested_put)(void *, int);
static void *nested_stream;
static int nested_width;
static int64_t WINAPI checked_read(void *buf, void *dst, size_t cap, int64_t n) {
    (void)buf;
    if (cap != 3 || n != 0x100000002LL)
        return 0;
    // The output stream shares this input stream's recursive CRT lock.
    if (nested_put(nested_stream, 7) != nested_stream)
        return 0;
    uint16_t unit = 0x77;
    memcpy(dst, &unit, nested_width);
    return 1;
}

static int unit(const BYTE *p, int width) {
    uint16_t result = 0;
    memcpy(&result, p, width);
    return result;
}

static int io(HMODULE dll, unsigned version, const struct names *s) {
    RESOLVE(void *, init_buf, s->buf_ctor, void *);
    RESOLVE(void, free_buf, s->buf_dtor, void *);
    RESOLVE(void, setg, s->setg, void *, void *, void *, void *);
    RESOLVE(void, setp, s->setp, void *, void *, void *);
    RESOLVE(void *, create, s->in_ctor, void *, void *, uint8_t, int);
    RESOLVE(void, destroy, s->in_dtor, void *);
    RESOLVE(void, destroy_out, s->out_dtor, void *);
    RESOLVE(void *, get, s->get_int, void *, void *);
    RESOLVE(void *, put, s->put_int, void *, int);
    RESOLVE(void *, read_input, s->read, void *, void *, int64_t);
    RESOLVE(int64_t, total, s->count, void *);
    BYTE memory[114], input[122], output[114], src[20] = {0}, dst[24], result[26];
    memset(memory, 0xcc, sizeof(memory));
    memset(input, 0xcc, sizeof(input));
    memset(output, 0xcc, sizeof(output));
    memset(dst, 0xcc, sizeof(dst));
    memset(result, 0xcc, sizeof(result));
    BYTE *buf = memory + 1, *in = input + 1, *out = output + 1;
    const int width = s->width;
    for (int i = 0; i < 7; i++)
        src[1 + i * width] = " -1234!"[i];
    CHECK(init_buf(buf) == buf);
    setg(buf, src + 1, src + 1, src + 1 + 7 * width);
    setp(buf, dst + 1, dst + 1 + 10 * width);
    CHECK(create(in, buf, 0, 1) == in);
    if (version == 60) {
        RESOLVE(void *, create_out, s->out_ctor6, void *, void *, uint8_t, uint8_t, int);
        CHECK(create_out(out, buf, 0, 1, 1) == out);
    } else {
        RESOLVE(void *, create_out, s->out_ctor, void *, void *, uint8_t, int);
        CHECK(create_out(out, buf, 0, 1) == out);
    }
    const int *vb;
    memcpy(&vb, in, sizeof(vb));
    CHECK(vb[0] == 0 && vb[1] == (version < 110 ? 16 : 24));
    memcpy(&vb, out, sizeof(vb));
    CHECK(vb[0] == 0 && vb[1] == (version < 110 ? 8 : 16));
    CHECK(get(in, result + 1) == in);
    int number;
    memcpy(&number, result + 1, sizeof(number));
    CHECK(number == -1234 && result[0] == 0xcc && result[5] == 0xcc);
    CHECK(put(out, number) == out);
    for (int i = 0; i < 5; i++)
        CHECK(unit(dst + 1 + i * width, width) == "-1234"[i]);
    CHECK(dst[1 + 5 * width] == 0xcc && dst[0] == 0xcc);
    CHECK(read_input(in, result + 1, -1) == in && total(in) == 0);
    CHECK(read_input(in, result + 1, 1) == in && total(in) == 1);
    CHECK(unit(result + 1, width) == '!');

    int slots = version == 60 ? 13 : (version < 100 ? 14 : 15);
    void **base, *custom[15], **vptr = custom;
    memcpy(&base, buf, sizeof(base));
    memcpy(custom, base, slots * sizeof(void *));
    custom[slots - 5] = (void *)seek_to;
    if (slots == 14)
        custom[7] = (void *)checked_read;
    memcpy(buf, &vptr, sizeof(vptr));
    if (version == 60) {
        RESOLVE(void *, seek, s->seek6, void *, void *, int64_t, int16_t, int16_t);
        CHECK(seek(buf, result + 1, -0x100000003LL, -7, -2) == result + 1);
    } else {
        RESOLVE(void *, seek, s->seek, void *, void *, int64_t, int, int);
        CHECK(seek(buf, result + 1, -0x100000003LL, -7, -2) == result + 1);
    }
    int64_t pos[3];
    memcpy(pos, result + 1, sizeof(pos));
    CHECK(pos[0] == -0x100000003LL && pos[1] == -7 && pos[2] == -2);
    CHECK(result[0] == 0xcc && result[25] == 0xcc);
    if (slots == 14) {
        RESOLVE(void *, checked, s->checked, void *, void *, size_t, int64_t);
        nested_put = put;
        nested_stream = out;
        nested_width = width;
        CHECK(checked(in, result + 1, 3, 0x100000002LL) == in);
        CHECK(total(in) == 1 && unit(result + 1, width) == 0x77);
        CHECK(unit(dst + 1 + 5 * width, width) == '7' && dst[1 + 6 * width] == 0xcc);
        nested_stream = NULL;
        nested_put = NULL;
    }
    memcpy(buf, &base, sizeof(base));
    destroy(in);
    destroy_out(out);
    free_buf(buf);
    CHECK(input[version < 110 ? 113 : 121] == 0xcc);
    CHECK(output[version < 110 ? 105 : 113] == 0xcc);
    CHECK(memory[version >= 80 && version <= 100 ? 113 : 105] == 0xcc);
    return 0;
}

static int strings(HMODULE dll, unsigned version, const struct names *s) {
    RESOLVE(void *, create, s->create, void *);
    RESOLVE(void *, copy_str, s->copy_str, void *, const void *, int, int);
    RESOLVE(void, destroy, s->destroy, void *);
    RESOLVE(void *, buffer, s->buffer, const void *);
    RESOLVE(void *, str, s->str, const void *, void *);
    RESOLVE(void *, put, s->put_int, void *, int);
    RESOLVE(void *, get, s->get_int, void *, void *);
    RESOLVE(int64_t, write_units, s->sputn, void *, const void *, int64_t);
    RESOLVE(const BYTE *, chars, s->c_str, const void *);
    RESOLVE(size_t, count, s->size, const void *);
    RESOLVE(void, free_str, s->free_str, void *);
    BYTE first[258], second[258], object[42], data[140] = {0};
    memset(first, 0xcd, sizeof(first));
    memset(second, 0xcd, sizeof(second));
    memset(object, 0xcd, sizeof(object));
    BYTE *a = first + 1, *b = second + 1, *owned = object + 1;
    const int width = s->width;
    CHECK(create(a) == a);
    CHECK(buffer(a) == a + 24);
    CHECK(put(a + 16, -542) == a + 16);
    for (int i = 0; i < 64; i++)
        data[1 + i * width] = (i == 6 ? 0 : 'X');
    CHECK(write_units(buffer(a), data + 1, 64) == 64);
    CHECK(str(a, owned) == owned && count(owned) == 68);
    const BYTE *text = chars(owned);
    CHECK(text != NULL && unit(text, width) == '-' && unit(text + 4 * width, width) == 'X');
    CHECK(unit(text + 10 * width, width) == 0 && unit(text + 67 * width, width) == 'X');
    CHECK(unit(text + 68 * width, width) == 0);
    CHECK(copy_str(b, owned, 3, 1) == b);
    CHECK(write_units(buffer(a), data + 1, 64) == 64);
    CHECK(count(owned) == 68 && unit(text + 67 * width, width) == 'X');
    destroy(a);
    free_str(owned);
    int number = 0;
    CHECK(get(b, &number) == b && number == -542);
    void **table;
    memcpy(&table, b + (version == 60 ? 160 : 152), sizeof(table));
    void *(WINAPI * deleting)(void *, unsigned) = (void *)table[0];
    CHECK(deleting(b + (version == 60 ? 160 : 152), 0) == b);
    CHECK(first[version == 60 ? 257 : 249] == 0xcd && second[version == 60 ? 257 : 249] == 0xcd);
    CHECK(object[version == 60 ? 33 : 41] == 0xcd);
    return 0;
}

int main(void) {
    const WCHAR *names[] = {L"msvcp60.dll",  L"msvcp80.dll",  L"msvcp90.dll",
                            L"msvcp100.dll", L"msvcp110.dll", L"msvcp120.dll"};
    const unsigned versions[] = {60, 80, 90, 100, 110, 120};
    for (unsigned i = 0; i < 6; i++) {
        HMODULE dll = LoadLibraryW(names[i]);
        CHECK(dll != NULL);
        for (int j = 0; j < (i == 0 ? 2 : 3); j++) {
            printf("streams %u class %d\n", versions[i], j);
            CHECK(io(dll, versions[i], &types[j]) == 0);
            if (versions[i] <= 90)
                CHECK(strings(dll, versions[i], &types[j]) == 0);
        }
        CHECK(FreeLibrary(dll));
    }
    puts("legacy streams ok");
    puts("PASS msvcp_legacy_streams");
    return 0;
}
