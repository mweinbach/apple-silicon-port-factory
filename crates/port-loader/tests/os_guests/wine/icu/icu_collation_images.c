// Win64 guest: unaligned binary inputs and outputs, image validation, and
// dependencies that must remain live after releasing the original handles.
#undef _WIN32_WINNT
#include "check.h"
#define LOAD(type, name, ...)                                              \
    type(__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(icu, #name); \
    CHECK(name != NULL)

int main(void) {
    HMODULE icu = LoadLibraryW(L"icu.dll");
    HANDLE heap = GetProcessHeap();
    CHECK(icu && heap);
    LOAD(void *, ucol_open, const char *, int *);
    LOAD(void, ucol_close, void *);
    LOAD(void, ucol_setReorderCodes, void *, const int *, int, int *);
    LOAD(int, ucol_getReorderCodes, const void *, int *, int, int *);
    LOAD(int, ucol_cloneBinary, const void *, BYTE *, int, int *);
    LOAD(void *, ucol_openBinary, const BYTE *, int, const void *, int *);
    LOAD(int, ucol_strcollUTF8, const void *, const char *, int, const char *, int, int *);
    int err = 0;
    void *base = ucol_open("root", &err), *coll = ucol_open("root", &err);
    CHECK(base && coll && err <= 0);
    const int scripts[2] = {14, 25}; // Greek before Latin.
    _Alignas(8) BYTE odd[10] = {0};
    memcpy(odd + 1, scripts, sizeof(scripts));
    ucol_setReorderCodes(coll, (void *)(odd + 1), 2, &err);
    CHECK(err <= 0);
    int size = ucol_cloneBinary(coll, NULL, 0, &err);
    CHECK(size > 256 && err == 15);
    BYTE *data = HeapAlloc(heap, 0, (SIZE_T)size + 2);
    CHECK(data != NULL);
    data[0] = data[size + 1] = 0xa5;
    err = 0;
    CHECK(ucol_cloneBinary(coll, data + 1, size, &err) == size && err <= 0);
    CHECK(data[0] == 0xa5 && data[size + 1] == 0xa5);
    ucol_close(coll);
    coll = ucol_openBinary(data + 1, size, base, &err);
    CHECK(coll && err <= 0);
    data[3] ^= 1; // Invalid ICU data magic.
    CHECK(!ucol_openBinary(data + 1, size, base, &err) && err == 3);
    memset(data, 0, (SIZE_T)size + 2);
    CHECK(HeapFree(heap, 0, data));
    ucol_close(base);
    err = 0;
    memset(odd, 0xa5, sizeof(odd));
    CHECK(ucol_getReorderCodes(coll, (void *)(odd + 1), 2, &err) == 2);
    CHECK(odd[0] == 0xa5 && odd[9] == 0xa5 && !memcmp(odd + 1, scripts, sizeof(scripts)));
    CHECK(ucol_strcollUTF8(coll, "\xce\xb1", 2, "a", 1, &err) < 0 && err <= 0);
    ucol_close(coll);

    LOAD(void *, uspoof_openFromSource, const char *, int, const char *, int, int *, void *, int *);
    LOAD(int, uspoof_serialize, void *, void *, int, int *);
    LOAD(void *, uspoof_openFromSerialized, const void *, int, int *, int *);
    LOAD(int, uspoof_getSkeletonUTF8, const void *, unsigned, const char *, int, char *, int, int *);
    LOAD(void, uspoof_close, void *);
    void *sc = uspoof_openFromSource("0061 ; 0062 0063 ; MA\n", -1, NULL, 0, NULL, NULL, &err);
    CHECK(sc && err <= 0);
    size = uspoof_serialize(sc, NULL, 0, &err);
    CHECK(size >= 96 && err == 15);
    data = HeapAlloc(heap, 0, (SIZE_T)size + 2);
    CHECK(data != NULL);
    data[0] = data[size + 1] = 0xa5;
    err = 0;
    CHECK(uspoof_serialize(sc, data + 1, size, &err) == size && err <= 0);
    CHECK(data[0] == 0xa5 && data[size + 1] == 0xa5);
    uspoof_close(sc);
    memset(odd, 0xa5, sizeof(odd));
    sc = uspoof_openFromSerialized(data + 1, size, (void *)(odd + 1), &err);
    CHECK(sc && err <= 0 && !memcmp(odd + 1, &size, sizeof(size)));
    CHECK(odd[0] == 0xa5 && odd[5] == 0xa5);
    memset(data + 13, 0xff, 4); // First lookup-table offset lies outside the image.
    CHECK(!uspoof_openFromSerialized(data + 1, size, NULL, &err) && err == 3);
    memset(data, 0, (SIZE_T)size + 2);
    CHECK(HeapFree(heap, 0, data));
    char out[4] = {0, 0, 0, '!'};
    err = 0;
    CHECK(uspoof_getSkeletonUTF8(sc, 0, "a", -1, out, 3, &err) == 2);
    CHECK(err <= 0 && !memcmp(out, "bc\0!", 4));
    uspoof_close(sc);
    CHECK(FreeLibrary(icu));
    puts("PASS icu_collation_images");
    return 0;
}
