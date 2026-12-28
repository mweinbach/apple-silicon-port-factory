// Legacy MSVC x64 messages::get uses an indirect result and a basic_string
// fallback by reference. Exercise both base behavior and a derived catalog.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define RESOLVE(ret, var, symbol, ...)                                   \
    ret(WINAPI *var)(__VA_ARGS__) = (void *)GetProcAddress(dll, symbol); \
    CHECK(var != NULL)

#define STR "?$basic_string@DU?$char_traits@D@std@@V?$allocator@D@2@@"
#define MSG "?$messages@D@std@@"

static volatile int closed;
static void *(WINAPI *copy_text)(void *, const void *);

static int WINAPI derived_open(void *self, const void *name, const void *loc) {
    return self && name && loc ? 19 : -1;
}

static void *WINAPI derived_get(void *self, void *out, int cat, int set, int message, const void *fallback) {
    if (!self || !out || !fallback || cat != 19 || set != 5 || message != 31)
        return NULL;
    return copy_text(out, fallback);
}

static void WINAPI derived_close(void *self, int cat) {
    if (self)
        closed = cat;
}

static int runtime(const wchar_t *name, unsigned version) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll != NULL);
    RESOLVE(void *, construct, "??0" MSG "QEAA@_K@Z", void *, size_t);
    RESOLVE(void, destroy, (version == 60 ? "??1" MSG "UEAA@XZ" : "??1" MSG "MEAA@XZ"), void *);
    RESOLVE(int, open_cat, "?open@" MSG "QEBAHAEBV" STR "2@AEBVlocale@2@@Z", const void *, const void *,
            const void *);
    RESOLVE(void *, get, "?get@" MSG "QEBA?AV" STR "2@HHHAEBV32@@Z", const void *, void *, int, int, int,
            const void *);
    RESOLVE(void *, base_get, "?do_get@" MSG "MEBA?AV" STR "2@HHHAEBV32@@Z", const void *, void *, int, int,
            int, const void *);
    RESOLVE(void, close_cat, "?close@" MSG "QEBAXH@Z", const void *, int);
    RESOLVE(const char *, text, "?c_str@" STR "std@@QEBAPEBDXZ", const void *);
    RESOLVE(void, drop_text, "??1" STR "std@@QEAA@XZ", void *);
    copy_text = (void *)GetProcAddress(dll, "??0" STR "std@@QEAA@AEBV01@@Z");
    CHECK(copy_text != NULL);

    unsigned char obj_bytes[18], in_bytes[42], out_bytes[42];
    memset(obj_bytes, 0x55, sizeof(obj_bytes));
    memset(in_bytes, 0x55, sizeof(in_bytes));
    memset(out_bytes, 0x55, sizeof(out_bytes));
    void *obj = obj_bytes + 1, *input = in_bytes + 1, *output = out_bytes + 1;
    const char fallback[] = "missing\0and beyond SSO";
    if (version == 60) {
        RESOLVE(void *, from_bytes, "??0" STR "std@@QEAA@PEBD_KAEBV?$allocator@D@1@@Z", void *, const char *,
                size_t, const void *);
        unsigned char allocator = 0;
        CHECK(from_bytes(input, fallback, sizeof(fallback) - 1, &allocator) == input);
    } else {
        RESOLVE(void *, from_bytes, "??0" STR "std@@QEAA@PEBD_K@Z", void *, const char *, size_t);
        CHECK(from_bytes(input, fallback, sizeof(fallback) - 1) == input);
    }
    CHECK(construct(obj, 2) == obj);
    uintptr_t locale = 0;
    CHECK(open_cat(obj, input, &locale) == -1);
    CHECK(get(obj, output, -1, 1, 2, input) == output);
    CHECK(text(input) != text(output));
    CHECK(memcmp(text(output), fallback, sizeof(fallback)) == 0);
    drop_text(output);
    void **vptr, *slots[4];
    memcpy(&vptr, obj, sizeof(vptr));
    CHECK(vptr && vptr[2] != NULL);
    memcpy(slots, vptr, sizeof(slots));
    slots[1] = (void *)derived_open;
    slots[2] = (void *)derived_get;
    slots[3] = (void *)derived_close;
    vptr = slots;
    memcpy(obj, &vptr, sizeof(vptr));
    int cat = open_cat(obj, input, &locale);
    CHECK(cat == 19);
    CHECK(base_get(obj, output, cat, 0, 0, input) == output);
    CHECK(memcmp(text(output), fallback, sizeof(fallback)) == 0);
    drop_text(output);
    CHECK(get(obj, output, cat, 5, 31, input) == output);
    drop_text(input);
    CHECK(memcmp(text(output), fallback, sizeof(fallback)) == 0);
    drop_text(output);
    closed = 0;
    close_cat(obj, cat);
    CHECK(closed == 19);
    destroy(obj);
    size_t end = version == 60 ? 33 : 41;
    CHECK(obj_bytes[0] == 0x55 && obj_bytes[17] == 0x55);
    CHECK(in_bytes[0] == 0x55 && in_bytes[end] == 0x55);
    CHECK(out_bytes[0] == 0x55 && out_bytes[end] == 0x55);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(runtime(L"msvcp60.dll", 60) == 0);
    CHECK(runtime(L"msvcp80.dll", 80) == 0);
    CHECK(runtime(L"msvcp90.dll", 90) == 0);
    puts("msvcp_messages ok");
    puts("PASS msvcp_messages");
    return 0;
}
