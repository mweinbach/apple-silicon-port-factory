// Win64 x64 probe of VC6/8/9 filebuf and derived fstream registrations.
// Exercise the member hidden return convention and the virtual-base flag.
#undef _WIN32_WINNT
#include "check.h"

#define BUF "?$basic_filebuf@DU?$char_traits@D@std@@@std@@"
#define STREAM "?$basic_fstream@DU?$char_traits@D@std@@@std@@"
#define RESOLVE(RET, VAR, NAME, ...)                                   \
    RET(WINAPI *VAR)(__VA_ARGS__) = (void *)GetProcAddress(dll, NAME); \
    CHECK(VAR != NULL)

typedef struct {
    int64_t off, pos;
    int state;
} Position;

static void *pointer(const void *at) {
    void *result;
    memcpy(&result, at, sizeof result);
    return result;
}

static int probe(const wchar_t *library, int ver, const char *path) {
    HMODULE dll = LoadLibraryW(library);
    CHECK(dll);
    RESOLVE(void *, ctor, "??0" BUF "QEAA@PEAU_iobuf@@@Z", void *, void *);
    RESOLVE(void, dtor, "??1" BUF "UEAA@XZ", void *);
    RESOLVE(void *, close_file, "?close@" BUF "QEAAPEAV12@XZ", void *);
    RESOLVE(uint8_t, is_open, "?is_open@" BUF "QEBA_NXZ", void *);
    RESOLVE(int, put, "?overflow@" BUF "MEAAHH@Z", void *, int);
    RESOLVE(int, peek, "?underflow@" BUF "MEAAHXZ", void *);
    RESOLVE(int, get, "?uflow@" BUF "MEAAHXZ", void *);
    RESOLVE(int, sync, "?sync@" BUF "MEAAHXZ", void *);
    RESOLVE(void *, seek,
            ver == 60 ? "?seekoff@" BUF "MEAA?AV?$fpos@H@2@_JW4seekdir@ios_base@2@H@Z"
                      : "?seekoff@" BUF "MEAA?AV?$fpos@H@2@_JHH@Z",
            void *, void *, int64_t, int, int);
    RESOLVE(void *, restore, "?seekpos@" BUF "MEAA?AV?$fpos@H@2@V32@H@Z", void *, void *, Position, int);
    RESOLVE(void *, buffer, "?rdbuf@" STREAM "QEBAPEAV?$basic_filebuf@DU?$char_traits@D@std@@@2@XZ",
            const void *);
    RESOLVE(void, destroy, "??_D" STREAM "QEAAXXZ", void *);
    RESOLVE(uint8_t, stream_open, "?is_open@" STREAM "QEBA_NXZ", const void *);
    RESOLVE(void, close_stream, "?close@" STREAM "QEAAXXZ", void *);

    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    void *(*make_file)(void) = (void *)GetProcAddress(crt, "tmpfile");
    int (*fclose_fn)(void *) = (void *)GetProcAddress(crt, "fclose");
    CHECK(make_file && fclose_fn);
    void *file = make_file();
    CHECK(file);
    uint8_t data[282], position[26];
    memset(data, 0xc3, sizeof data);
    memset(position, 0x6e, sizeof position);
    uint8_t *obj = data + 1;
    void *out = position + 1;
    size_t size = ver == 60 ? 152 : 144;
    CHECK(ctor(obj, file) == obj && is_open(obj) == 1 && obj[size] == 0xc3);
    void **table = (void **)GetProcAddress(dll, "??_7" BUF "6B@");
    CHECK(table && pointer(obj) == table && pointer(obj + size - 8) == file);
    int(WINAPI * virtual_put)(void *, int) = table[1];
    CHECK(virtual_put(obj, 0x7a) == 0x7a && put(obj, 0xf6) == 0xf6);
    CHECK(sync(obj) == 0 && seek(obj, out, 0, 0, 3) == out);
    Position pos;
    memcpy(&pos, out, sizeof pos);
    CHECK(!pos.off && !pos.pos && !pos.state && position[0] == 0x6e && position[25] == 0x6e);
    CHECK(peek(obj) == 0x7a && get(obj) == 0x7a && get(obj) == 0xf6 && get(obj) == -1);
    pos.off = 1;
    CHECK(restore(obj, out, pos, 1) == out && get(obj) == 0xf6);
    CHECK(seek(obj, out, 0, 99, 1) == out);
    memcpy(&pos, out, sizeof pos);
    CHECK(pos.off == -1 && !pos.pos && !pos.state);
    dtor(obj);
    CHECK(fclose_fn(file) == 0); // borrowed FILE outlives the buffer
    CHECK(ctor(obj, NULL) == obj && !is_open(obj) && !close_file(obj));
    CHECK(put(obj, 65) == -1 && get(obj) == -1);
    dtor(obj);

    memset(data, 0x5a, sizeof data);
    if (ver == 60) {
        RESOLVE(void *, make, "??0" STREAM "QEAA@PEBDH@Z", void *, const char *, int, int);
        CHECK(make(obj, path, 0x33, 1) == obj);
    } else {
        RESOLVE(void *, make, "??0" STREAM "QEAA@PEBDHH@Z", void *, const char *, int, int, int);
        CHECK(make(obj, path, 0x33, 0x40, 1) == obj);
    }
    CHECK(stream_open(obj) == 1 && buffer(obj) == obj + 24);
    CHECK(pointer(obj + 24) == table);
    int *vb = pointer(obj), *vb2 = pointer(obj + 16);
    CHECK(vb && vb2 && vb[1] == (int)size + 24 && vb2[1] == (int)size + 8);
    CHECK(pointer(obj + vb[1]) == (void *)GetProcAddress(dll, "??_7" STREAM "6B@"));
    CHECK(put(buffer(obj), 0x61) == 0x61 && seek(buffer(obj), out, 0, 0, 1) == out);
    CHECK(get(buffer(obj)) == 0x61);
    close_stream(obj);
    CHECK(!stream_open(obj));
    close_stream(obj);
    int state;
    memcpy(&state, obj + vb[1] + (ver == 60 ? 8 : 16), sizeof state);
    CHECK(state == 2);
    destroy(obj);
    CHECK(data[0] == 0x5a && obj[size + 24 + 96] == 0x5a);
    CHECK(FreeLibrary(crt) && FreeLibrary(dll));
    return 0;
}

int main(void) {
    char temp[MAX_PATH], path[MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, temp) && GetTempFileNameA(temp, "fbs", 0, path));
    CHECK(!probe(L"msvcp60.dll", 60, path));
    CHECK(!probe(L"msvcp80.dll", 80, path));
    CHECK(!probe(L"msvcp90.dll", 90, path));
    CHECK(DeleteFileA(path));
    puts("PASS msvcp_filebuf");
    return 0;
}
