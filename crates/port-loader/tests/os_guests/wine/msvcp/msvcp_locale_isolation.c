// Confirm independent DLL global slots and default streambuf locale
// capture. The inbox DLL deliberately forwards the VC14 objects.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#define STREAMBUF "?$basic_streambuf@DU?$char_traits@D@std@@@std@@"
#define GET(lib, symbol) ((void *)GetProcAddress(lib, symbol))
typedef void *(WINAPI *read_slot)(void);
typedef void *(WINAPI *one)(void *);
typedef void *(WINAPI *two)(void *, const void *);
typedef struct {
    unsigned version;
    HMODULE dll;
    read_slot current;
    void *global_slot;
    void *classic_slot;
    void *classic;
    void *initial;
    void *table;
    one drop_ref;
    one empty;
    two swap;
    unsigned char active[18];
    unsigned char saved[18];
} runtime;

static void *word(const void *base, size_t offset) {
    void *value;
    memcpy(&value, (const unsigned char *)base + offset, sizeof(value));
    return value;
}
static unsigned refs(const void *imp) {
    unsigned value;
    memcpy(&value, (const unsigned char *)imp + 8, sizeof(value));
    return value;
}
static void *imp(runtime *r, const void *object) {
    return word(object, r->version < 140 ? 0 : 8);
}
static void *global(runtime *r) {
    return r->current ? r->current() : word(r->global_slot, 0);
}
static int intact(runtime *r, const unsigned char *mem) {
    return mem[0] == 0xa5 && mem[r->version < 140 ? 9 : 17] == 0xa5;
}
static int drop(runtime *r, void *storage) {
    void *p = imp(r, storage);
    CHECK(p != NULL);
    void *last = r->drop_ref(p);
    if (last) {
        CHECK(last == p);
        void *(WINAPI * destroy)(void *, unsigned) = word(word(last, 0), 0);
        CHECK(destroy && destroy(last, 1) == p);
    }
    return 0;
}

static int load(runtime *r, const char *name, unsigned version) {
    r->version = version;
    HMODULE h = r->dll = LoadLibraryA(name);
    CHECK(h != NULL);
    r->classic_slot = GET(h, "?_Clocptr@_Locimp@locale@std@@0PEAV123@EA");
    read_slot classic = GET(h, "?classic@locale@std@@SAAEBV12@XZ");
    CHECK(classic && r->classic_slot);
    const void *object = classic();
    CHECK(object != NULL);
    r->classic = imp(r, object);
    CHECK(r->classic && r->classic == word(r->classic_slot, 0));
    r->table = word(r->classic, 0);
    CHECK(r->table != NULL);
    if (version == 60) {
        r->global_slot = GET(h, "?_Global@_Locimp@locale@std@@0PEAV123@EA");
        CHECK(r->global_slot);
    } else {
        r->current = GET(h, "?_Getgloballocale@locale@std@@CAPEAV_Locimp@12@XZ");
        CHECK(r->current);
        CHECK(r->table == GET(h, "??_7_Locimp@locale@std@@6B@"));
    }
    r->initial = global(r);
    CHECK(r->initial && word(r->initial, 0) == r->table);
    r->empty = GET(h, "?empty@locale@std@@SA?AV12@XZ");
    r->swap = GET(h, "?global@locale@std@@SA?AV12@AEBV12@@Z");
    r->drop_ref = GET(h, version < 110 ? "?_Decref@facet@locale@std@@QEAAPEAV123@XZ"
                                       : "?_Decref@facet@locale@std@@UEAAPEAV_Facet_base@3@XZ");
    CHECK(r->empty && r->swap && r->drop_ref);
    return 0;
}

static int capture(runtime *r, void *expected) {
    unsigned char storage[114], result[18];
    const size_t size = r->version >= 80 && r->version <= 100 ? 112 : 104;
    memset(storage, 0xa5, sizeof(storage));
    memset(result, 0xa5, sizeof(result));
    void *buf = storage + 1;
    one init = GET(r->dll, "??0" STREAMBUF "IEAA@XZ");
    void(WINAPI * destroy)(void *) = GET(r->dll, "??1" STREAMBUF "UEAA@XZ");
    // VC6 getloc is not const. VC8 and later export the const member.
    void *(WINAPI * getloc)(const void *, void *) =
        GET(r->dll, r->version == 60 ? "?getloc@" STREAMBUF "QEAA?AVlocale@2@XZ"
                                     : "?getloc@" STREAMBUF "QEBA?AVlocale@2@XZ");
    CHECK(init && destroy && getloc);
    unsigned before = refs(expected);
    CHECK(init(buf) == buf);
    CHECK(getloc(buf, result + 1) == result + 1);
    CHECK(imp(r, result + 1) == expected && intact(r, result));
    CHECK(refs(expected) == before + 2);
    destroy(buf);
    CHECK(refs(expected) == before + 1);
    CHECK(storage[0] == 0xa5 && storage[size + 1] == 0xa5);
    CHECK(drop(r, result + 1) == 0);
    CHECK(refs(expected) == before);
    return 0;
}

int main(void) {
    static const unsigned versions[] = {60, 80, 90, 100, 110, 120, 140, 140};
    static const char *names[] = {"msvcp60.dll",  "msvcp80.dll",  "msvcp90.dll",  "msvcp100.dll",
                                  "msvcp110.dll", "msvcp120.dll", "msvcp140.dll", "msvcp_win.dll"};
    runtime all[8] = {0};
    for (int i = 0; i < 8; ++i) {
        CHECK(load(&all[i], names[i], versions[i]) == 0);
        for (int j = 0; j < i; ++j) {
            int shared = versions[i] == versions[j];
            CHECK((all[i].classic_slot == all[j].classic_slot) == shared);
            CHECK((all[i].classic == all[j].classic) == shared);
            CHECK((all[i].table == all[j].table) == shared);
        }
    }
    for (int i = 0; i < 7; ++i) {
        runtime *r = &all[i];
        memset(r->active, 0xa5, sizeof(r->active));
        memset(r->saved, 0xa5, sizeof(r->saved));
        CHECK(r->empty(r->active + 1) == r->active + 1);
        CHECK(r->swap(r->saved + 1, r->active + 1) == r->saved + 1);
        CHECK(imp(r, r->saved + 1) == r->initial);
        CHECK(intact(r, r->active) && intact(r, r->saved));
        for (int j = 0; j < 8; ++j) {
            runtime *owner = &all[j == 7 ? 6 : j];
            void *expected = owner <= r ? imp(owner, owner->active + 1) : owner->initial;
            CHECK(global(&all[j]) == expected);
            CHECK(word(all[j].classic_slot, 0) == all[j].classic);
        }
    }
    for (int i = 0; i < 8; ++i)
        CHECK(capture(&all[i], global(&all[i])) == 0);
    for (int i = 6; i >= 0; --i) {
        runtime *r = &all[i];
        unsigned char previous[18];
        memset(previous, 0xa5, sizeof(previous));
        CHECK(r->swap(previous + 1, r->saved + 1) == previous + 1);
        CHECK(imp(r, previous + 1) == imp(r, r->active + 1) && intact(r, previous));
        CHECK(global(r) == r->initial);
        CHECK(drop(r, previous + 1) == 0);
        CHECK(drop(r, r->saved + 1) == 0);
        CHECK(drop(r, r->active + 1) == 0);
    }
    for (int i = 7; i >= 0; --i)
        CHECK(FreeLibrary(all[i].dll));
    puts("PASS msvcp_locale_isolation");
    return 0;
}
