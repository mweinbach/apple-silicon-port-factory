// VC8/VC9 standard stream getters refer to objects independent of _Ptr_* writes.
#undef _WIN32_WINNT
#include "check.h"

static void *seen[24];
static unsigned count;

static int check_one(HMODULE dll, const char *getter, const char *object, const char *cell) {
    void *(__cdecl * get)(void) = (void *)GetProcAddress(dll, getter);
    void *data = (void *)GetProcAddress(dll, object);
    void *volatile *slot = (void *)GetProcAddress(dll, cell);
    CHECK(get && data && slot && data != (void *)slot);
    CHECK(get() == data && *slot == data);
    for (unsigned i = 0; i < count; ++i)
        CHECK(seen[i] != data);
    CHECK(count < sizeof(seen) / sizeof(*seen));
    seen[count++] = data;
    *slot = NULL;
    void *found = get();
    *slot = data;
    CHECK(found == data);
    return 0;
}

#define ONE(LABEL, NAME, IO, TAG)                                                                         \
    CHECK(check_one(                                                                                      \
              dll, "?_" LABEL "_func@std@@YAAEAV?$basic_" IO "@" TAG "U?$char_traits@" TAG "@std@@@1@XZ", \
              "?" NAME "@std@@3V?$basic_" IO "@" TAG "U?$char_traits@" TAG "@std@@@1@A",                  \
              "?_Ptr_" NAME "@std@@3PEAV?$basic_" IO "@" TAG "U?$char_traits@" TAG "@std@@@1@EA") == 0)

#define GROUP(TAG, LABEL, NAME)                       \
    do {                                              \
        ONE(LABEL "in", NAME "in", "istream", TAG);   \
        ONE(LABEL "out", NAME "out", "ostream", TAG); \
        ONE(LABEL "err", NAME "err", "ostream", TAG); \
        ONE(LABEL "log", NAME "log", "ostream", TAG); \
    } while (0)

static int probe(const WCHAR *name) {
    HMODULE dll = LoadLibraryW(name);
    CHECK(dll != NULL);
    GROUP("D", "C", "c");
    GROUP("_W", "Wc", "wc");
    GROUP("G", "Wc", "wc");
    CHECK(FreeLibrary(dll));
    return 0;
}

int main(void) {
    CHECK(probe(L"msvcp80.dll") == 0);
    CHECK(probe(L"msvcp90.dll") == 0);
    CHECK(count == 24);
    puts("PASS msvcp_standard_getters");
    return 0;
}
