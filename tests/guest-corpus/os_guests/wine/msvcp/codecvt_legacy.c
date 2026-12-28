#undef _WIN32_WINNT
#include "check.h"

// VC6 through VC10 return a pair of DWORDs in RAX. VC11/12 use a hidden
// return pointer. Both C++ members put the return buffer after 'this'.
typedef struct {
    uint32_t handle, page;
} Pair;
typedef struct {
    uint32_t page, mb_max;
    int classic;
    uint8_t lead[32];
} Vector;
typedef Pair (*GetPair)(void);
typedef Vector (*GetVector)(void);
typedef void *(*GetMember)(const void *, void *);
typedef int (*Decode)(uint16_t *, const char *, size_t, uint32_t *, const void *);
typedef int (*Encode)(char *, uint16_t, uint32_t *, const void *);
typedef void *(*Ctor)(void *, size_t);
typedef void (*Dtor)(void *);
typedef uint8_t (*Always)(const void *);
typedef int (*Query)(const void *);
typedef int (*Input)(const void *, uint32_t *, const char *, const char *, const char **, uint16_t *,
                     uint16_t *, uint16_t **);
typedef size_t (*Cat)(void);
typedef size_t *(*GetId)(void);
typedef void (*InitCvt)(void *, const void *);
typedef size_t (*ToWide)(uint16_t *, const char **, size_t, uint32_t *);
typedef size_t (*ToBytes)(char *, const uint16_t **, size_t, uint32_t *);

static int c99(const wchar_t *dll) {
    HMODULE m = LoadLibraryW(dll);
    CHECK(m);
    ToWide to_wide = (ToWide)GetProcAddress(m, "mbsrtowcs");
    ToBytes to_bytes = (ToBytes)GetProcAddress(m, "wcsrtombs");
    CHECK(to_wide && to_bytes);
    uint32_t state[2] = {0, 0x87654321};
    const char text[] = "test";
    const char *src = text;
    uint16_t wide[5];
    CHECK(to_wide(wide, &src, 2, state) == 2 && src == text + 2);
    CHECK(to_wide(wide + 2, &src, 3, state) == 2 && !src);
    const uint16_t *units = wide;
    state[0] = 0xdeadbeef;
    CHECK(to_bytes(NULL, &units, 0, state) == 4 && units == wide);
    CHECK(state[0] == 0 && state[1] == 0x87654321);
    char buf[5];
    CHECK(to_bytes(buf, &units, sizeof buf, state) == 4 && !units);
    CHECK(!memcmp(buf, text, sizeof buf));
    CHECK(FreeLibrary(m));
    return 0;
}

static int test(const wchar_t *dll, int ver) {
    HMODULE m = LoadLibraryW(dll);
    CHECK(m);
    FARPROC get = GetProcAddress(m, "_Getcvt");
    GetMember member = (GetMember)GetProcAddress(m, "?_Getcvt@_Locinfo@std@@QEBA?AU_Cvtvec@@XZ");
    Decode decode = (Decode)GetProcAddress(m, "_Mbrtowc");
    Encode encode = (Encode)GetProcAddress(m, "_Wcrtomb");
    CHECK(get && member && decode && encode);
    uint8_t storage[46];
    memset(storage, 0xcc, sizeof storage);
    void *cvt = storage + 1;
    CHECK(member(NULL, cvt) == cvt && storage[0] == 0xcc);
    if (ver < 110) {
        Pair value = ((GetPair)get)();
        CHECK(sizeof value == 8 && !memcmp(cvt, &value, 8) && storage[9] == 0xcc);
        value = (Pair){0x411, 932};
        memcpy(cvt, &value, 8);
    } else {
        Vector value = ((GetVector)get)();
        CHECK(sizeof value == 44 && !memcmp(cvt, &value, 44) && storage[45] == 0xcc);
        value = (Vector){932, 2, 0, {0}};
        value.lead[16] = 4;
        memcpy(cvt, &value, 44);
    }
    uint32_t state[2] = {0, 0x12345678};
    uint16_t wc = 0;
    const char str[] = "\x82\xa0"
                       "a";
    CHECK(decode(&wc, str, 1, state, cvt) == -2 && state[0] == 0x82);
    CHECK(decode(&wc, str + 1, 1, state, cvt) == 2 && state[0] == 0 && wc == 0x3042);
    char out[5];
    CHECK(encode(out, wc, state, cvt) == 2 && !memcmp(out, str, 2));
    CHECK(state[1] == 0x12345678);

    Ctor ctor = (Ctor)GetProcAddress(m, "??0?$codecvt@GDH@std@@QEAA@_K@Z");
    Dtor destroy = (Dtor)GetProcAddress(m, ver == 60 ? "??1?$codecvt@GDH@std@@UEAA@XZ"
                                                     : "??1?$codecvt@GDH@std@@MEAA@XZ");
    Always always = (Always)GetProcAddress(m, "?always_noconv@codecvt_base@std@@QEBA_NXZ");
    Query max_length = (Query)GetProcAddress(m, "?max_length@codecvt_base@std@@QEBAHXZ");
    Query enc = (Query)GetProcAddress(m, "?encoding@codecvt_base@std@@QEBAHXZ");
    Input input = (Input)GetProcAddress(m, "?in@?$codecvt@GDH@std@@QEBAHAEAHPEBD1AEAPEBDPEAG3AEAPEAG@Z");
    CHECK(ctor && destroy && always && max_length && enc && input);
    uint8_t raw[66];
    memset(raw, 0xce, sizeof raw);
    void *obj = raw + 1;
    CHECK(ctor(obj, UINT64_C(0x100000072)) == obj);
    void *vptr = NULL;
    memcpy(&vptr, obj, sizeof vptr);
    CHECK(vptr && vptr == (void *)GetProcAddress(m, "??_7?$codecvt@GDH@std@@6B@"));
    size_t *id = (size_t *)GetProcAddress(m, "?id@?$codecvt@GDH@std@@2V0locale@2@A");
    CHECK(id && id != (size_t *)GetProcAddress(m, "?id@?$codecvt@DDH@std@@2V0locale@2@A"));
    uint64_t refs;
    memcpy(&refs, raw + 9, 8);
    CHECK(refs == (ver < 110 ? UINT64_C(0x100000072) : 0x72));
    CHECK(raw[0] == 0xce && raw[ver < 110 ? 25 : 65] == 0xce);
    CHECK(!always(obj) && max_length(obj) == 5 && enc(obj) == (ver == 90 || ver == 100));
    memcpy(raw + 17, cvt, ver < 110 ? 8 : 44);
    const char *next = NULL;
    uint16_t wide[2] = {0}, *wrote = NULL;
    CHECK(input(obj, state, str, str + 1, &next, wide, wide + 2, &wrote) == 1);
    CHECK(next == str + 1 && wrote == wide && state[0] == 0x82);
    CHECK(input(obj, state, next, str + 3, &next, wide, wide + 2, &wrote) == 0);
    CHECK(next == str + 3 && wrote == wide + 2 && state[0] == 0 && state[1] == 0x12345678);
    CHECK(wide[0] == 0x3042 && wide[1] == 'a');
    if (ver == 60) {
        Cat cat = (Cat)GetProcAddress(m, "?_Getcat@?$codecvt@GDH@std@@SA_KXZ");
        CHECK(cat && cat() == 2);
    }
    if (ver == 80 || ver == 90) {
        GetId get_id = (GetId)GetProcAddress(m, "?_Id_func@?$codecvt@GDH@std@@SAAEAVid@locale@2@XZ");
        CHECK(get_id && get_id() == id);
        InitCvt init = (InitCvt)GetProcAddress(
            m, "?_Initcvt@?$basic_filebuf@GU?$char_traits@G@std@@@std@@IEAAXPEAV?$codecvt@GDH@2@@Z");
        CHECK(init);
        uintptr_t buf[18];
        memset(buf, 0xce, sizeof buf);
        init(buf, obj);
        CHECK(!buf[2] && buf[4] == (uintptr_t)&buf[2] && buf[14] == (uintptr_t)obj);
    }
    destroy(obj);
    CHECK(FreeLibrary(m));
    return 0;
}
int main(void) {
    CHECK(!c99(L"msvcp60.dll") && !c99(L"msvcp70.dll") && !c99(L"msvcp71.dll"));
    CHECK(!test(L"msvcp60.dll", 60));
    CHECK(!test(L"msvcp80.dll", 80));
    CHECK(!test(L"msvcp90.dll", 90));
    CHECK(!test(L"msvcp100.dll", 100));
    CHECK(!test(L"msvcp110.dll", 110));
    CHECK(!test(L"msvcp120.dll", 120));
    puts("PASS codecvt_legacy");
    return 0;
}
