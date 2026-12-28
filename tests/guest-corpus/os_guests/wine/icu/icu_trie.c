// Win64 ICU code point tries, guest callbacks, inline table use and binary ABI.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(result, name, ...)                                              \
    result(__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(icu, #name); \
    CHECK(name != NULL)

// UCPTrie with 32-bit data, as consumed by the guest's inline macros.
typedef struct Trie {
    const uint16_t *index;
    const uint32_t *data;
    int indexLength, dataLength, highStart;
    uint16_t shiftedHigh;
    int8_t kind, width;
    uint32_t reserved32;
    uint16_t reserved16, indexNull;
    int dataNull;
    uint32_t nullValue;
} Trie;

typedef uint32_t(__cdecl *Filter)(const void *, uint32_t);
typedef struct State {
    uint32_t mask, calls;
} State;
static uint32_t __cdecl coalesce(const void *context, uint32_t value) {
    State *state = (State *)context;
    state->calls++;
    return 0x80000000u | (value & state->mask);
}

int main(void) {
    HMODULE icu = LoadLibraryW(L"icu.dll");
    CHECK(icu != NULL);
    BIND(void *, umutablecptrie_open, uint32_t, uint32_t, int *);
    BIND(void *, umutablecptrie_clone, const void *, int *);
    BIND(void, umutablecptrie_close, void *);
    BIND(void, umutablecptrie_set, void *, int, uint32_t, int *);
    BIND(void, umutablecptrie_setRange, void *, int, int, uint32_t, int *);
    BIND(uint32_t, umutablecptrie_get, const void *, int);
    BIND(int, umutablecptrie_getRange, const void *, int, int, uint32_t, Filter, const void *, uint32_t *);
    BIND(Trie *, umutablecptrie_buildImmutable, void *, int, int, int *);
    BIND(void *, umutablecptrie_fromUCPTrie, const Trie *, int *);
    BIND(const void *, u_getIntPropertyMap, int, int *);
    BIND(void *, umutablecptrie_fromUCPMap, const void *, int *);
    BIND(int, ucptrie_getType, const Trie *);
    BIND(int, ucptrie_getValueWidth, const Trie *);
    BIND(uint32_t, ucptrie_get, const Trie *, int);
    BIND(int, ucptrie_getRange, const Trie *, int, int, uint32_t, Filter, const void *, uint32_t *);
    BIND(int, ucptrie_internalSmallIndex, const Trie *, int);
    BIND(int, ucptrie_internalSmallU8Index, const Trie *, int, uint8_t, uint8_t);
    BIND(int, ucptrie_internalU8PrevIndex, const Trie *, int, const uint8_t *, const uint8_t *);
    BIND(int, ucptrie_toBinary, const Trie *, void *, int, int *);
    BIND(Trie *, ucptrie_openFromBinary, int, int, const void *, int, int *, int *);
    BIND(void, ucptrie_close, Trie *);

    int err = 0;
    void *b = umutablecptrie_open(0, 0xdeadbeef, &err);
    CHECK(b && !err);
    umutablecptrie_setRange(b, 65, 69, 5, &err);
    umutablecptrie_setRange(b, 70, 72, 9, &err);
    umutablecptrie_set(b, 0x1f914, 0x88888888, &err);
    CHECK(!err && umutablecptrie_get(b, -1) == 0xdeadbeef);
    void *copy = umutablecptrie_clone(b, &err);
    CHECK(copy && !err);
    umutablecptrie_set(copy, 65, 55, &err);
    CHECK(!err && umutablecptrie_get(copy, 65) == 55 && umutablecptrie_get(b, 65) == 5);
    umutablecptrie_close(copy);

    State state = {3, 0};
    _Alignas(8) BYTE odd[16] = {0};
    uint32_t value = 0;
    CHECK(umutablecptrie_getRange(b, 65, 0, 0, coalesce, &state, (uint32_t *)(odd + 1)) == 72);
    memcpy(&value, odd + 1, sizeof(value));
    CHECK(state.calls && value == 0x80000001u && odd[0] == 0 && odd[5] == 0);
    Trie *trie = umutablecptrie_buildImmutable(b, 0, 1, &err);
    CHECK(trie && !err && umutablecptrie_get(b, 65) == 0);
    umutablecptrie_close(b);
    CHECK(ucptrie_getType(trie) == 0 && ucptrie_getValueWidth(trie) == 1);
    CHECK(ucptrie_get(trie, 65) == 5 && ucptrie_get(trie, 0x110000) == 0xdeadbeef);
    CHECK(ucptrie_getRange(trie, 0xd800, 2, 99, NULL, NULL, &value) == 0xdfff && value == 99);
    CHECK(ucptrie_getRange(trie, 65, 0, 0, coalesce, &state, &value) == 72 && value == 0x80000001u);
    CHECK(trie->kind == 0 && trie->width == 1 && trie->indexLength >= 1024);
    CHECK(trie->data[trie->index[1] + 1] == 5 && trie->highStart > 0x1f914);
    int slot = ucptrie_internalSmallIndex(trie, 0x1f914);
    CHECK(slot > 0 && slot < trie->dataLength && trie->data[slot] == 0x88888888u);
    CHECK(ucptrie_internalSmallU8Index(trie, 0x1f, 0x24, 0x14) == slot);
    const uint8_t bytes[] = {0xf0, 0x9f, 0xa4, 0x94};
    CHECK(ucptrie_internalU8PrevIndex(trie, 0x94, bytes, bytes + 3) == ((slot << 3) | 3));

    uint32_t image[2048] = {0};
    int n = ucptrie_toBinary(trie, NULL, 0, &err);
    CHECK(n > 16 && n < (int)sizeof(image) && err == 15);
    err = 0;
    CHECK(ucptrie_toBinary(trie, image, n - 1, &err) == n && err == 15 && image[0] == 0);
    err = 0;
    CHECK(ucptrie_toBinary(trie, image, n, &err) == n && err == 0 && image[0] == 0x54726933);
    ucptrie_close(trie);
    CHECK(!ucptrie_openFromBinary(0, 0, image, n, NULL, &err) && err == 3);
    memset(odd, 0, sizeof(odd));
    trie = ucptrie_openFromBinary(-1, -1, image, sizeof(image), (int *)(odd + 5), (int *)(odd + 1));
    int actual = 0;
    memcpy(&err, odd + 1, sizeof(err));
    memcpy(&actual, odd + 5, sizeof(actual));
    CHECK(trie && !err && actual == n && ucptrie_get(trie, 0x1f914) == 0x88888888u);
    b = umutablecptrie_fromUCPTrie(trie, &err);
    ucptrie_close(trie);
    CHECK(b && !err && umutablecptrie_get(b, 70) == 9);
    umutablecptrie_close(b);
    const void *gc = u_getIntPropertyMap(0x1005, &err);
    CHECK(gc && !err);
    b = umutablecptrie_fromUCPMap(gc, &err);
    CHECK(b && !err && umutablecptrie_get(b, 65) == 1 && umutablecptrie_get(b, 0x301) == 6);
    umutablecptrie_close(b);
    CHECK(FreeLibrary(icu));
    puts("PASS icu_trie");
    return 0;
}
