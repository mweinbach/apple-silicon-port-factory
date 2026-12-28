#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    uint32_t page, max_bytes;
    int is_c;
    uint8_t lead[32];
} Cvt;
typedef struct {
    const void **table;
    uint32_t refs, padding, maxcode, mode;
} UtfFacet;
typedef void *(*Ctor)(void *, const void *, uint32_t, uint32_t, size_t);
typedef int (*Convert)(const void *, uint64_t *, const char *, const char *, const char **, uint16_t *,
                       uint16_t *, uint16_t **);
typedef void (*Dtor)(void *);
typedef Cvt (*GetCvt)(void);
typedef int (*Decode)(uint16_t *, const char *, size_t, uint64_t *, const Cvt *);
typedef int (*Encode)(char *, uint16_t, uint64_t *, const Cvt *);

static int overridden(const void *self, uint64_t *state, const char *p, const char *end, const char **read,
                      uint16_t *dst, uint16_t *dst_end, uint16_t **wrote) {
    if (!self || !state || end != p + 1 || p[0] != 'Q' || dst_end != dst + 1)
        return 2;
    *state = UINT64_C(0x123456789abcdef0);
    *read = end;
    dst[0] = 0x2603;
    *wrote = dst_end;
    return 0;
}

static int test_facet(const wchar_t *dll) {
    HMODULE m = LoadLibraryW(dll);
    CHECK(m);
    Ctor ctor = (Ctor)GetProcAddress(
        m, "??0?$codecvt@_SDU_Mbstatet@@@std@@QEAA@AEBV_Locinfo@1@KW4_Codecvt_mode@1@_K@Z");
    Dtor destroy = (Dtor)GetProcAddress(m, "??1?$codecvt@_SDU_Mbstatet@@@std@@MEAA@XZ");
    Convert input = (Convert)GetProcAddress(
        m, "?in@?$codecvt@_SDU_Mbstatet@@@std@@QEBAHAEAU_Mbstatet@@PEBD1AEAPEBDPEA_S3AEAPEA_S@Z");
    GetCvt get = (GetCvt)GetProcAddress(m, "_Getcvt");
    Decode decode = (Decode)GetProcAddress(m, "_Mbrtowc");
    Encode encode = (Encode)GetProcAddress(m, "__Wcrtomb_lk");
    CHECK(ctor && destroy && input && get && decode && encode);

    unsigned char raw[sizeof(UtfFacet) + 2];
    memset(raw, 0xce, sizeof raw);
    void *object = raw + 1;
    CHECK(ctor(object, NULL, 0x10ffff, 4, 123) == object);
    UtfFacet snapshot;
    memcpy(&snapshot, object, sizeof snapshot);
    CHECK(sizeof snapshot == 24 && snapshot.table && snapshot.refs == 123);
    CHECK(snapshot.maxcode == 0x10ffff && snapshot.mode == 4);
    CHECK(raw[0] == 0xce && raw[sizeof raw - 1] == 0xce);

    const char text[] = "\xef\xbb\xbf\xf0\x9f\x93\x98";
    const char *read = NULL;
    uint16_t wide[2] = {0}, *wrote = NULL;
    uint64_t state = UINT64_C(0x123456789abc0000);
    CHECK(input(object, &state, text, text + 3, &read, wide, wide + 1, &wrote) == 1);
    CHECK(read == text && wrote == wide && state == UINT64_C(0x123456789abc0000));
    CHECK(input(object, &state, text, text + 7, &read, wide, wide + 1, &wrote) == 0);
    CHECK(read == text + 6 && wrote == wide + 1 && wide[0] == 0xd83d);
    CHECK(state == UINT64_C(0x123456789abcdcc0));
    CHECK(input(object, &state, read, text + 7, &read, wide + 1, wide + 2, &wrote) == 0);
    CHECK(read == text + 7 && wrote == wide + 2 && wide[1] == 0xdcd8);
    CHECK(state == UINT64_C(0x123456789abc0001));

    const void *custom[10] = {0};
    custom[6] = (const void *)&overridden;
    UtfFacet subclass = snapshot;
    subclass.table = custom;
    const char source[] = "Q";
    CHECK(input(&subclass, &state, source, source + 1, &read, wide, wide + 1, &wrote) == 0);
    CHECK(read == source + 1 && wrote == wide + 1 && wide[0] == 0x2603);
    CHECK(state == UINT64_C(0x123456789abcdef0));
    destroy(object);

    Cvt cvt = get();
    CHECK(sizeof cvt == 44 && cvt.max_bytes > 0 && cvt.max_bytes <= 5);
    cvt = (Cvt){65001, 4, 0, {0}};
    char out[5] = {0};
    CHECK(encode(out, 0x20ac, &state, &cvt) == 3 && !memcmp(out, "\xe2\x82\xac", 4));
    CHECK(decode(wide, out, 2, &state, &cvt) == -2);
    CHECK(decode(wide, out, 3, &state, &cvt) == 3 && wide[0] == 0x20ac);
    CHECK(decode(wide, text + 3, 4, &state, &cvt) == -1);
    CHECK(state == UINT64_C(0x123456789abcdef0));
    CHECK(FreeLibrary(m));
    return 0;
}

int main(void) {
    CHECK(test_facet(L"msvcp140.dll") == 0);
    CHECK(test_facet(L"msvcp_win.dll") == 0);
    puts("PASS msvcp_codecvt");
    return 0;
}
