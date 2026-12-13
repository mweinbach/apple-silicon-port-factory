// Exercise unaligned ICU C arguments and Win64 stack slots, including
// variadic arguments beyond the direct native thunk's twelve slots.
#undef _WIN32_WINNT
#include "check.h"
#include <stdarg.h>

#define ICU_BIND(module, result, symbol, ...)                                       \
    result(__cdecl *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)

typedef int32_t(__cdecl *TraceV)(char *, int32_t, int32_t, const char *, va_list);

static int32_t trace_list(TraceV vf, char *out, int32_t capacity, const char *spec, ...) {
    va_list args;
    va_start(args, spec);
    int32_t n = vf(out, capacity, 0, spec, args);
    va_end(args);
    return n;
}

static int32_t get_i32(const void *src) {
    int32_t value;
    memcpy(&value, src, sizeof(value));
    return value;
}

static int locale_checks(HMODULE icu, HMODULE common) {
    ICU_BIND(icu, void *, uenum_openCharStringsEnumeration, const char *const *, int32_t, int32_t *);
    ICU_BIND(common, int32_t, uenum_count, void *, int32_t *);
    ICU_BIND(common, void, uenum_close, void *);
    ICU_BIND(icu, int32_t, uloc_acceptLanguage, char *, int32_t, int32_t *, const char **, int32_t, void *,
             int32_t *);
    ICU_BIND(common, int32_t, uloc_getDisplayLanguage, const char *, const char *, WCHAR *, int32_t,
             int32_t *);
    ICU_BIND(icu, void, ulocdata_getCLDRVersion, uint8_t *, int32_t *);
    ICU_BIND(icu, void *, ures_openDirect, const char *, const char *, int32_t *);
    ICU_BIND(icu, void *, ures_getByKey, const void *, const char *, void *, int32_t *);
    ICU_BIND(icu, const char *, ures_getUTF8StringByKey, const void *, const char *, char *, int32_t *,
             int8_t, int32_t *);
    ICU_BIND(icu, void, ures_close, void *);

    uint64_t status_bits = 0, match_bits = 0;
    int32_t *status = (void *)((uint8_t *)&status_bits + 1);
    int32_t *matched = (void *)((uint8_t *)&match_bits + 1);
    const char *languages[] = {"en", "fr"};
    const char *accept[] = {"ja", "fr"};
    uint8_t unaligned[sizeof(languages) + 1];
    memcpy(unaligned + 1, languages, sizeof(languages));
    void *available = uenum_openCharStringsEnumeration((const char *const *)(unaligned + 1), 2, status);
    CHECK(available && get_i32(status) <= 0 && uenum_count(available, status) == 2);
    char out[40] = {0};
    CHECK(uloc_acceptLanguage(out, sizeof(out), matched, accept, 2, available, status) == 2);
    CHECK(get_i32(status) <= 0 && get_i32(matched) == 1 && !strcmp(out, "fr"));
    uenum_close(available);

    uint8_t version[6] = {0xcc, 0, 0, 0, 0, 0xcc};
    ulocdata_getCLDRVersion(version + 1, status);
    CHECK(get_i32(status) <= 0 && version[0] == 0xcc && version[1] && version[5] == 0xcc);
    uint8_t text[18];
    memset(text, 0xdd, sizeof(text));
    CHECK(uloc_getDisplayLanguage("en_US", "en", (WCHAR *)(text + 1), 8, status) == 7);
    CHECK(get_i32(status) <= 0 && !memcmp(text + 1, L"English", 16));
    CHECK(text[0] == 0xdd && text[17] == 0xdd);
    CHECK(uloc_getDisplayLanguage("en_US", "en", NULL, 0, status) == 7);
    CHECK(get_i32(status) == 15);

    status_bits = 0;
    void *root = ures_openDirect(NULL, "root", status);
    CHECK(root && get_i32(status) <= 0);
    void *layout = ures_getByKey(root, "layout", NULL, status);
    CHECK(layout && get_i32(status) <= 0);
    ures_close(root);
    int32_t len = sizeof(out);
    CHECK(ures_getUTF8StringByKey(layout, "characters", out, &len, 1, status) == out);
    CHECK(len == 13 && !strcmp(out, "left-to-right") && get_i32(status) <= 0);
    ures_close(layout);
    return 0;
}

typedef void(__cdecl *TraceEntry)(const void *, int32_t);
typedef void(__cdecl *TraceExit)(const void *, int32_t, const char *, va_list);
typedef void(__cdecl *TraceData)(const void *, int32_t, int32_t, const char *, va_list);

static volatile int observed;
static void __cdecl on_entry(const void *context, int32_t id) {
    (void)context;
    (void)id;
    ++observed;
}

static int trace_state(HMODULE icu, HMODULE common) {
    ICU_BIND(icu, void, utrace_setFunctions, const void *, TraceEntry, TraceExit, TraceData);
    ICU_BIND(common, void, utrace_getFunctions, const void **, TraceEntry *, TraceExit *, TraceData *);
    ICU_BIND(common, void, utrace_setLevel, int32_t);
    ICU_BIND(icu, int32_t, utrace_getLevel, void);
    ICU_BIND(icu, void, u_cleanup, void);
    ICU_BIND(icu, void, u_init, int32_t *);

    const void *saved, *current;
    TraceEntry e0, e;
    TraceExit x0, x;
    TraceData d0, d;
    int32_t status = 0;
    int32_t was = utrace_getLevel();
    utrace_getFunctions(&saved, &e0, &x0, &d0);
    utrace_setLevel(-77);
    CHECK(utrace_getLevel() == -1);
    utrace_setLevel(77);
    utrace_setFunctions(&status, on_entry, NULL, NULL);
    u_init(&status);
    u_cleanup();
    utrace_getFunctions(&current, &e, &x, &d);
    CHECK(utrace_getLevel() == 9 && current == &status);
    CHECK(e == on_entry && !x && !d && status <= 0 && !observed);
    utrace_setFunctions(saved, e0, x0, d0);
    utrace_setLevel(was);
    return 0;
}

static int trace_checks(HMODULE icu, HMODULE common) {
    ICU_BIND(common, int32_t, utrace_format, char *, int32_t, int32_t, const char *, ...);
    ICU_BIND(icu, int32_t, utrace_vformat, char *, int32_t, int32_t, const char *, va_list);
    ICU_BIND(common, const char *, utrace_functionName, int32_t);
    CHECK(!strcmp(utrace_functionName(0x1003), "ucnv_clone"));
    char out[96] = {0};
    const char *ten = "0102030405060708090a";
    CHECK(utrace_format(out, sizeof(out), 0, "%b%b%b%b%b%b%b%b%b%b", 1, 2, 3, 4, 5, 6, 7, 8, 9, 10) == 21);
    CHECK(!strcmp(out, ten));
    const char expected[] = "tag 0000002a 0041 03bb 0000 ";
    CHECK(trace_list(utrace_vformat, out, sizeof(out), "%s %d %S", "tag", 42, L"A\x03bb", -1) ==
          (int32_t)sizeof(expected));
    CHECK(!strcmp(out, expected));
    return 0;
}

int main(void) {
    HMODULE icu = LoadLibraryW(L"icu.dll");
    HMODULE common = LoadLibraryW(L"icuuc.dll");
    CHECK(icu && common);
    CHECK(locale_checks(icu, common) == 0);
    CHECK(trace_checks(icu, common) == 0);
    CHECK(trace_state(icu, common) == 0);
    CHECK(FreeLibrary(common) && FreeLibrary(icu));
    puts("PASS icu_locale_trace");
    return 0;
}
