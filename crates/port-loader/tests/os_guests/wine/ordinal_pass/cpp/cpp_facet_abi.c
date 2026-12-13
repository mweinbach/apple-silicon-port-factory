// Static arrays are exported data, not pointer variables. Check a readable
// vtable and call its virtual reference-count methods from the guest.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(R,F,N,...) R (WINAPI *F)(__VA_ARGS__) = (void *)GetProcAddress(dll, N); CHECK(F)
#define INPUT "?$num_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@AEBAHPEADAEAV?$istreambuf_iterator@DU?$char_traits@D@std@@@3@1"
#define TIME "?$time_get@DV?$istreambuf_iterator@DU?$char_traits@D@std@@@std@@@std@@"
#define FLOAT "AEAVios_base@3@PEAH@Z@4QBDB"
static int test(const char *name, int v) {
    HMODULE dll = LoadLibraryA(name);
    CHECK(dll);
    BIND(void *, build, "??0time_base@std@@QEAA@_K@Z", void *, size_t);
    BIND(void, init, "??_Ftime_base@std@@QEAAXXZ", void *);
    BIND(void, destroy, "??1time_base@std@@UEAA@XZ", void *);
    BYTE raw[18];
    memset(raw, 0xac, sizeof raw);
    BYTE *obj = raw + 1;
    CHECK(build(obj, UINT64_C(0x100000002)) == obj);
    void **table;
    size_t refs;
    memcpy(&table, obj, 8);
    memcpy(&refs, obj + 8, 8);
    CHECK(table && table[0]);
    CHECK(refs == (v >= 110 ? UINT64_C(0xacacacac00000002) : UINT64_C(0x100000002)));
    if (v >= 110) {
        void (*retain)(void *) = (void *)table[1];
        void *(*release)(void *) = (void *)table[2];
        retain(obj);
        CHECK(release(obj) == NULL && release(obj) == NULL && release(obj) == obj);
        if (v == 141) CHECK(table == (void *)GetProcAddress(dll, "??_7time_base@std@@6B@"));
    }
    destroy(obj);
    CHECK(memcmp(obj, &table, 8));
    init(obj);
    CHECK(!memcmp(obj, &table, 8));
    memcpy(&refs, obj + 8, 8);
    CHECK((DWORD)refs == 0);
    void *(*drop)(void *, unsigned) = (void *)table[0];
    CHECK(drop(obj, 0) == obj);
    CHECK(raw[0] == 0xac && raw[17] == 0xac);
    if (v >= 110) {
        const char *integer = (void *)GetProcAddress(dll, "?_Src@?1??_Getifld@" INPUT "HAEBVlocale@3@@Z@4QBDB");
        const char *decimal = (void *)GetProcAddress(dll, v < 140 ? "?_Src@?3??_Getffld@" INPUT FLOAT : "?_Src@?1??_Getffld@" INPUT FLOAT);
        const char *hex = (void *)GetProcAddress(dll, "?_Src@?1??_Getffldx@" INPUT FLOAT);
        CHECK(integer && !strcmp(integer, "0123456789ABCDEFabcdef-+Xx"));
        CHECK(decimal && !strcmp(decimal, "0123456789-+Ee"));
        CHECK(hex && !strcmp(hex, "0123456789ABCDEFabcdef-+XxPp"));
        BIND(void, values, "??$_Getvals@_W@" TIME "IEAAX_WAEBV_Locinfo@1@@Z", void *, WORD, const void *);
        BIND(void, tidy, "?_Tidy@" TIME "AEAAXXZ", void *);
        BIND(void *, make, "??0_Locinfo@std@@QEAA@PEBD@Z", void *, const char *);
        BIND(void, dispose, "??1_Locinfo@std@@QEAA@XZ", void *);
        BYTE info[256] = {0}, dates[90];
        memset(dates, 0xa5, sizeof dates);
        CHECK(make(info, "C") == info);
        values(dates + 1, 0, info);
        dispose(info);
        const WCHAR *strings[3];
        memcpy(strings, dates + 17, 24);
        CHECK(strings[0] && strings[1] && strings[2]);
        CHECK(!wcsncmp(strings[0], L":Sun:Sunday:", 12));
        CHECK(!wcsncmp(strings[1], L":Jan:January:", 13));
        CHECK(!wcscmp(strings[2], L":AM:am:PM:pm"));
        tidy(dates + 1);
        CHECK(dates[0] == 0xa5 && dates[16] == 0xa5 && dates[41] == 0xa5 && dates[89] == 0xa5);
    }
    if (v == 141) {
        int *counter = (void *)GetProcAddress(dll, "?_Init_cnt@_UShinit@std@@0HA");
        BIND(void *, acquire, "??0_UShinit@std@@QEAA@XZ", void *);
        BIND(void, relinquish, "??1_UShinit@std@@QEAA@XZ", void *);
        BIND(void *, assign, "??4_UShinit@std@@QEAAAEAV01@AEBV01@@Z", void *, const void *);
        BYTE left = 0x67, right = 0x4f;
        CHECK(counter && acquire(&left) == &left && *counter == 1);
        CHECK(assign(&left, &right) == &left && left == 0x67 && *counter == 1);
        CHECK(acquire(&right) == &right && *counter == 2);
        relinquish(&right);
        CHECK(*counter == 1);
        relinquish(&left);
        CHECK(!*counter && right == 0x4f && left == 0x67);
    }
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    CHECK(!test("msvcp60.dll", 60));
    CHECK(!test("msvcp90.dll", 90));
    CHECK(!test("msvcp100.dll", 100));
    CHECK(!test("msvcp110.dll", 110));
    CHECK(!test("msvcp120.dll", 120));
    CHECK(!test("msvcp140.dll", 140));
    CHECK(!test("msvcp_win.dll", 141));
    puts("PASS cpp_facet_abi");
    return 0;
}
