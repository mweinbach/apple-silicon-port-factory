// x64 MSVCP140 and inbox input: hidden ctor argument, narrowing, callback,
// unaligned fpos and numeric results, and distinct get/getline semantics.
#undef _WIN32_WINNT
#include "check.h"

#define BUFFER "?$basic_streambuf@DU?$char_traits@D@std@@@std@@"
#define INPUT_CLASS "?$basic_istream@DU?$char_traits@D@std@@@std@@"
#define RESOLVE(ret, local, spelling, ...)                                   \
    ret(WINAPI *local)(__VA_ARGS__) = (void *)GetProcAddress(dll, spelling); \
    CHECK(local != NULL)

static volatile unsigned events;
static void WINAPI buf_lock(void *self) {
    (void)self;
    events = events * 10 + 1;
}
static void WINAPI buf_unlock(void *self) {
    (void)self;
    events = events * 10 + 3;
}
static int64_t WINAPI partial(void *self, unsigned char *dst, int64_t n) {
    (void)self;
    events = events * 10 + 2;
    if (n != 0x100000002LL)
        return 0;
    *dst = 0xea;
    return 1;
}

// _Ipfx consults the stream's locale, independently of the buffer's.
// A guest underflow can replace that locale while the facet is in use.
static void *(WINAPI *imbue_base)(void *, void *, const void *);
static void *(WINAPI *decref)(void *);
static void(WINAPI *refill)(void *, void *, void *, void *);
static void *stream_base, *private_imp, *saved_locale[2];
static volatile unsigned reentered;
static int WINAPI replace_locale(void *self) {
    void *old[2];
    static char text[] = "#42";
    if (++reentered != 1)
        return -1;
    if (imbue_base(stream_base, old, saved_locale) != old || old[1] != private_imp || decref(old[1]) ||
        !HeapValidate(GetProcessHeap(), 0, private_imp))
        return -1;
    refill(self, text, text, text + 3);
    return '#';
}

static int test_locale(HMODULE dll, void *buf, void *stream, void **vtable) {
    RESOLVE(void *, new_imp, "?_New_Locimp@_Locimp@locale@std@@CAPEAV123@_N@Z", uint8_t);
    RESOLVE(void, add_facet, "?_Locimp_Addfac@_Locimp@locale@std@@CAXPEAV123@PEAVfacet@23@_K@Z", void *,
            void *, size_t);
    RESOLVE(void *, facet_ctor, "??0?$ctype@D@std@@QEAA@PEBF_N_K@Z", void *, const uint16_t *, uint8_t,
            size_t);
    RESOLVE(void, facet_dtor, "??1?$ctype@D@std@@MEAA@XZ", void *);
    RESOLVE(size_t, id_value, "??Bid@locale@std@@QEAA_KXZ", void *);
    RESOLVE(uint8_t, prefix, "?_Ipfx@" INPUT_CLASS "QEAA_N_N@Z", void *, uint8_t);
    RESOLVE(int, peek, "?peek@" INPUT_CLASS "QEAAHXZ", void *);
    imbue_base = (void *)GetProcAddress(dll, "?imbue@ios_base@std@@QEAA?AVlocale@2@AEBV32@@Z");
    decref = (void *)GetProcAddress(dll, "?_Decref@facet@locale@std@@UEAAPEAV_Facet_base@3@XZ");
    refill = (void *)GetProcAddress(dll, "?setg@" BUFFER "IEAAXPEAD00@Z");
    void *id = (void *)GetProcAddress(dll, "?id@?$ctype@D@std@@2V0locale@2@A");
    CHECK(imbue_base && decref && refill && id);
    uint16_t masks[256] = {0};
    uint8_t raw[50] = {0};
    masks['#'] = 8;
    void *facet = raw + 1;
    CHECK(facet_ctor(facet, masks, 0, 1) == facet);
    private_imp = new_imp(0);
    CHECK(private_imp && HeapValidate(GetProcessHeap(), 0, private_imp));
    add_facet(private_imp, facet, id_value(id));
    void *locale[2] = {0, private_imp};
    stream_base = (uint8_t *)stream + 24;
    CHECK(imbue_base(stream_base, saved_locale, locale) == saved_locale);
    CHECK(saved_locale[1] && !decref(private_imp));
    reentered = 0;
    vtable[6] = (void *)replace_locale;
    refill(buf, NULL, NULL, NULL);
    CHECK(prefix(stream, 0) == 1 && reentered == 1 && peek(stream) == '4');
    CHECK(!HeapValidate(GetProcessHeap(), 0, private_imp));
    CHECK(!decref(saved_locale[1]));
    facet_dtor(facet);
    CHECK(raw[0] == 0 && raw[49] == 0);
    return 0;
}

__attribute__((naked)) static void *dirty_line(void *func, void *self, void *dst, int64_t n, unsigned delim) {
    __asm__("movq %rcx, %rax\n\t"
            "movq %rdx, %rcx\n\t"
            "movq %r8, %rdx\n\t"
            "movq %r9, %r8\n\t"
            "movl 40(%rsp), %r9d\n\t"
            "jmp *%rax");
}

static int input_test(const WCHAR *name) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll != NULL);
    RESOLVE(void *, create, "??0" BUFFER "IEAA@XZ", void *);
    RESOLVE(void, destroy, "??1" BUFFER "UEAA@XZ", void *);
    RESOLVE(void, setg, "?setg@" BUFFER "IEAAXPEAD00@Z", void *, void *, void *, void *);
    RESOLVE(void *, ctor, "??0" INPUT_CLASS "QEAA@PEAV?$basic_streambuf@DU?$char_traits@D@std@@@1@_N1@Z",
            void *, void *, uint8_t, uint8_t, int);
    RESOLVE(void, dtor, "??_D" INPUT_CLASS "QEAAXXZ", void *);
    RESOLVE(void *, number, "??5" INPUT_CLASS "QEAAAEAV01@AEAH@Z", void *, void *);
    RESOLVE(uint8_t, prefix, "?_Ipfx@" INPUT_CLASS "QEAA_N_N@Z", void *, uint8_t);
    RESOLVE(int64_t, count, "?gcount@" INPUT_CLASS "QEBA_JXZ", void *);
    RESOLVE(void *, get, "?get@" INPUT_CLASS "QEAAAEAV12@PEAD_JD@Z", void *, void *, int64_t, uint8_t);
    RESOLVE(void *, line, "?getline@" INPUT_CLASS "QEAAAEAV12@PEAD_JD@Z", void *, void *, int64_t, uint8_t);
    RESOLVE(int, peek, "?peek@" INPUT_CLASS "QEAAHXZ", void *);
    RESOLVE(void *, read_input, "?read@" INPUT_CLASS "QEAAAEAV12@PEAD_J@Z", void *, void *, int64_t);
    RESOLVE(void *, tell, "?tellg@" INPUT_CLASS "QEAA?AV?$fpos@U_Mbstatet@@@2@XZ", void *, void *);
    void **vtable = (void *)GetProcAddress(dll, "??_7" INPUT_CLASS "6B@");
    const int *vbtable = (const int *)GetProcAddress(dll, "??_8" INPUT_CLASS "7B@");
    CHECK(vtable && vbtable && vbtable[0] == 0 && vbtable[1] == 24);
    unsigned char buffer[106] = {0}, object[122] = {0}, dst[12], pos[26];
    char source[] = "42 \tAb!cd";
    void *buf = buffer + 1, *self = object + 1, **slots, **original, *vptr;
    CHECK(create(buf) == buf);
    setg(buf, source, source, source + sizeof(source) - 1);
    CHECK(ctor(self, buf, 0, 0, 1) == self);
    memcpy(&vptr, self, sizeof(vptr));
    CHECK(vptr == vbtable);
    memcpy(&vptr, object + 25, sizeof(vptr));
    CHECK(vptr == vtable);
    memset(dst, 0xcc, sizeof(dst));
    int value;
    CHECK(number(self, dst + 1) == self);
    memcpy(&value, dst + 1, sizeof(value));
    CHECK(value == 42 && dst[0] == 0xcc && dst[5] == 0xcc);
    CHECK(prefix(self, 0) && peek(self) == 'A');
    CHECK(get(self, dst + 1, 3, '!') == self);
    CHECK(count(self) == 2 && memcmp(dst + 1, "Ab", 3) == 0);
    CHECK(peek(self) == '!' && count(self) == 0);
    CHECK(dirty_line((void *)line, self, dst + 1, 1, 0x76543221) == self);
    CHECK(count(self) == 1 && !dst[1] && peek(self) == 'c');
    void *custom[15];
    memcpy(&original, buf, sizeof(original));
    memcpy(custom, original, sizeof(custom));
    custom[1] = (void *)buf_lock;
    custom[2] = (void *)buf_unlock;
    custom[8] = (void *)partial;
    slots = custom;
    memcpy(buf, &slots, sizeof(slots));
    CHECK(test_locale(dll, buf, self, custom) == 0);
    custom[6] = original[6];
    events = 0;
    CHECK(read_input(self, dst + 1, 0x100000002LL) == self);
    CHECK(events == 123 && count(self) == 1 && dst[1] == 0xea);
    CHECK(peek(self) == -1 && events == 12313);
    memset(pos, 0xcc, sizeof(pos));
    CHECK(tell(self, pos + 1) == pos + 1);
    const int64_t invalid[3] = {-1, 0, 0};
    CHECK(!memcmp(pos + 1, invalid, sizeof(invalid)) && pos[0] == 0xcc && pos[25] == 0xcc);
    memcpy(buf, &original, sizeof(original));
    dtor(self);
    destroy(buf);
    CHECK(!buffer[0] && !buffer[105] && !object[0] && !object[121]);
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(input_test(L"msvcp140.dll") == 0);
    CHECK(input_test(L"msvcp_win.dll") == 0);
    puts("istream ok");
    puts("PASS msvcp_istream");
    return 0;
}
