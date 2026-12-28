// Win64 guest: ICU direct names, both legacy forwarders, a callback into
// guest code, unaligned output and the eighth argument on the guest stack.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#define LOAD(module, type, name, ...)                                         \
    type(__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(name != NULL)

typedef struct {
    const void *context;
    int32_t length, start, index, limit, reserved;
    void *slots[10];
} Iterator;
_Static_assert(offsetof(Iterator, slots) == 32 && sizeof(Iterator) == 112, "UCharIterator");
static unsigned callbacks;
static int32_t(__cdecl *native_next)(Iterator *);
static int32_t __cdecl guest_next(Iterator *iter) {
    ++callbacks;
    return native_next(iter);
}

int main(void) {
    HMODULE icu = LoadLibraryW(L"icu.dll");
    HMODULE i18n = LoadLibraryW(L"icuin.dll");
    HMODULE common = LoadLibraryW(L"icuuc.dll");
    CHECK(icu && i18n && common);
    LOAD(i18n, void *, ucol_openRules, const WCHAR *, int, int, int, void *, int *);
    LOAD(icu, void, ucol_close, void *);
    LOAD(i18n, void, ucol_getVersion, const void *, BYTE *);
    LOAD(icu, void, uiter_setString, Iterator *, const WCHAR *, int);
    LOAD(icu, int, ucol_strcollIter, const void *, Iterator *, Iterator *, int *);
    LOAD(i18n, int, ucol_nextSortKeyPart, const void *, Iterator *, uint32_t *, BYTE *, int, int *);
    LOAD(icu, void *, usearch_openFromCollator, const WCHAR *, int, const WCHAR *, int, const void *, void *,
         int *);
    LOAD(i18n, int, usearch_first, void *, int *);
    LOAD(icu, int, usearch_getMatchedText, const void *, WCHAR *, int, int *);
    LOAD(i18n, void, usearch_close, void *);
    int err = 0;
    void *coll = ucol_openRules(L"&z < a", -1, -1, 2, NULL, &err);
    CHECK(coll && err <= 0);
    BYTE version[6] = {0};
    ucol_getVersion(coll, version + 1);
    CHECK(version[1] && !version[5]);
    Iterator left, right;
    uiter_setString(&left, L"a", -1);
    uiter_setString(&right, L"z", -1);
    native_next = left.slots[5];
    left.slots[5] = (void *)guest_next;
    CHECK(ucol_strcollIter(coll, &left, &right, &err) > 0 && callbacks && err <= 0);
    BYTE state[10] = {0}, key[5] = {0};
    CHECK(ucol_nextSortKeyPart(coll, &left, (void *)(state + 1), key, 4, &err) > 0);
    CHECK(!state[0] && !state[9] && key[0] && !key[4] && err <= 0);
    void *search = usearch_openFromCollator(L"cat", -1, L"a cat", -1, coll, NULL, &err);
    CHECK(search && usearch_first(search, &err) == 2);
    BYTE out[12];
    memset(out, 0xaa, sizeof(out));
    CHECK(usearch_getMatchedText(search, (void *)(out + 1), 2, &err) == 3 && err == 15);
    CHECK(!memcmp(out + 1, L"ca", 4) && out[0] == 0xaa && out[5] == 0xaa);
    usearch_close(search);
    ucol_close(coll);

    LOAD(icu, void *, uspoof_open, int *);
    LOAD(i18n, int, uspoof_getSkeletonUTF8, const void *, unsigned, const char *, int, char *, int, int *);
    LOAD(icu, void, uspoof_close, void *);
    err = 0;
    void *checker = uspoof_open(&err);
    CHECK(checker && err <= 0);
    CHECK(uspoof_getSkeletonUTF8(checker, 0, "m", -1, (char *)out, 3, &err) == 2);
    CHECK(!memcmp(out, "rn", 3) && err <= 0);
    uspoof_close(checker);

    LOAD(common, void *, usprep_openByType, int, int *);
    LOAD(icu, int, usprep_prepare, const void *, const WCHAR *, int, WCHAR *, int, int, void *, int *);
    LOAD(common, void, usprep_close, void *);
    void *profile = usprep_openByType(0, &err);
    CHECK(profile && err <= 0);
    BYTE odd_error[6] = {0};
    CHECK(usprep_prepare(profile, L"A\u00adB", -1, (void *)(out + 1), 3, 0, NULL, (void *)(odd_error + 1)) ==
          2);
    CHECK(!memcmp(out + 1, L"ab", 6) && !memcmp(odd_error, "\0\0\0\0\0", 6));
    usprep_close(profile);
    CHECK(FreeLibrary(common) && FreeLibrary(i18n) && FreeLibrary(icu));
    puts("PASS icu_collation");
    return 0;
}
