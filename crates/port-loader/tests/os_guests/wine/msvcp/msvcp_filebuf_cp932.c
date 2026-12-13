// Win64 member hidden return, converted get area and variable-width tellg.
#undef _WIN32_WINNT
#include "check.h"

#define FILEBUF "?$basic_filebuf@_WU?$char_traits@_W@std@@@std@@"
#define BUFFER "?$basic_streambuf@_WU?$char_traits@_W@std@@@std@@"
#define RESOLVE(RET, VAR, NAME, ...)                                   \
    RET(WINAPI *VAR)(__VA_ARGS__) = (void *)GetProcAddress(dll, NAME); \
    CHECK(VAR != NULL)

typedef struct {
    int64_t off, pos;
    int state;
} Position;

static int probe(const wchar_t *lib) {
    HMODULE dll = LoadLibraryW(lib);
    CHECK(dll);
    RESOLVE(void *, make_facet, "??0?$codecvt@_WDH@std@@QEAA@_K@Z", void *, size_t);
    RESOLVE(void, destroy_facet, "??1?$codecvt@_WDH@std@@MEAA@XZ", void *);
    RESOLVE(void *, ctor, "??0" FILEBUF "QEAA@PEAU_iobuf@@@Z", void *, void *);
    RESOLVE(void, dtor, "??1" FILEBUF "UEAA@XZ", void *);
    RESOLVE(void, init, "?_Initcvt@" FILEBUF "IEAAXPEAV?$codecvt@_WDH@2@@Z", void *, const void *);
    RESOLVE(uint16_t, put, "?sputc@" BUFFER "QEAAG_W@Z", void *, uint16_t);
    RESOLVE(uint16_t, peek, "?sgetc@" BUFFER "QEAAGXZ", void *);
    RESOLVE(uint16_t, consume, "?sbumpc@" BUFFER "QEAAGXZ", void *);
    RESOLVE(void *, seek, "?pubseekoff@" BUFFER "QEAA?AV?$fpos@H@2@_JHH@Z", void *, void *, int64_t, int,
            int);
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    void *(*new_file)(void) = (void *)GetProcAddress(crt, "tmpfile");
    int (*close_file)(void *) = (void *)GetProcAddress(crt, "fclose");
    CHECK(new_file && close_file);
    void *fp = new_file();
    CHECK(fp);
    uint8_t bytes[146], cvt[26], position[26];
    memset(bytes, 0x77, sizeof bytes);
    memset(cvt, 0xda, sizeof cvt);
    memset(position, 0xee, sizeof position);
    uint8_t *buf = bytes + 1, *facet = cvt + 1, *out = position + 1;
    CHECK(make_facet(facet, 1) == facet);
    uint32_t japanese[] = {0x0411, 932};
    memcpy(facet + 16, japanese, sizeof japanese);
    CHECK(ctor(buf, fp) == buf);
    init(buf, facet);
    static const uint16_t chars[] = {0x3042, 65, 0x3043};
    static const int64_t offsets[] = {0, 2, 3, 5};
    for (int i = 0; i < 3; ++i)
        CHECK(put(buf, chars[i]) == chars[i]);
    CHECK(seek(buf, out, 0, 0, 1) == out);
    Position pos;
    for (int i = 0; i < 3; ++i) {
        CHECK(peek(buf) == chars[i] && peek(buf) == chars[i]);
        CHECK(seek(buf, out, 0, 1, 1) == out);
        memcpy(&pos, out, sizeof pos);
        CHECK(!pos.off && pos.pos == offsets[i] && !pos.state);
        CHECK(consume(buf) == chars[i]);
        CHECK(seek(buf, out, 0, 1, 1) == out);
        memcpy(&pos, out, sizeof pos);
        CHECK(!pos.off && pos.pos == offsets[i + 1] && !pos.state);
    }
    CHECK(consume(buf) == UINT16_MAX);
    CHECK(seek(buf, out, 0, 0, 1) == out && peek(buf) == 0x3042);
    CHECK(seek(buf, out, 2, 1, 1) == out && peek(buf) == 65);
    CHECK(seek(buf, out, INT64_MAX, 1, 1) == out);
    memcpy(&pos, out, sizeof pos);
    CHECK(pos.off == -1 && !pos.pos && !pos.state);
    CHECK(consume(buf) == 65 && peek(buf) == 0x3043);
    dtor(buf);
    destroy_facet(facet);
    CHECK(close_file(fp) == 0);
    CHECK(bytes[0] == 0x77 && bytes[145] == 0x77);
    CHECK(cvt[0] == 0xda && cvt[25] == 0xda);
    CHECK(position[0] == 0xee && position[25] == 0xee);
    CHECK(FreeLibrary(crt) && FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(!probe(L"msvcp80.dll"));
    CHECK(!probe(L"msvcp90.dll"));
    puts("PASS msvcp_filebuf_cp932");
    return 0;
}
