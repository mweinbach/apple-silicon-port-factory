// Win64 BiDi paragraph views, odd buffers, guest class callbacks, 12-slot transform.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(result, name, ...)                                              \
    result(__cdecl *name)(__VA_ARGS__) = (void *)GetProcAddress(icu, #name); \
    CHECK(name != NULL)

typedef int(__cdecl *Class)(const void *, int);
static int __cdecl char_class(const void *context, int code) {
    unsigned *calls = (unsigned *)context;
    ++*calls;
    return code == 'a' ? 1 : 23;
}
static int read_int(const void *p) {
    int n;
    memcpy(&n, p, sizeof(n));
    return n;
}

int main(void) {
    HMODULE icu = LoadLibraryW(L"icu.dll");
    CHECK(icu != NULL);
    BIND(void *, ubidi_open, void);
    BIND(void *, ubidi_openSized, int, int, int *);
    BIND(void, ubidi_close, void *);
    BIND(void, ubidi_setPara, void *, const WCHAR *, int, uint8_t, uint8_t *, int *);
    BIND(void, ubidi_setLine, const void *, int, int, void *, int *);
    BIND(void, ubidi_setContext, void *, const WCHAR *, int, const WCHAR *, int, int *);
    BIND(const WCHAR *, ubidi_getText, const void *);
    BIND(int, ubidi_getLength, const void *);
    BIND(int, ubidi_getProcessedLength, const void *);
    BIND(int, ubidi_getResultLength, const void *);
    BIND(uint8_t, ubidi_getParaLevel, const void *);
    BIND(uint8_t, ubidi_getLevelAt, const void *, int);
    BIND(const uint8_t *, ubidi_getLevels, void *, int *);
    BIND(int, ubidi_getDirection, const void *);
    BIND(int, ubidi_getBaseDirection, const WCHAR *, int);
    BIND(int, ubidi_countRuns, void *, int *);
    BIND(int, ubidi_countParagraphs, void *);
    BIND(int, ubidi_getParagraph, const void *, int, int *, int *, uint8_t *, int *);
    BIND(void, ubidi_getParagraphByIndex, const void *, int, int *, int *, uint8_t *, int *);
    BIND(int, ubidi_getVisualRun, void *, int, int *, int *);
    BIND(void, ubidi_getLogicalRun, const void *, int, int *, uint8_t *);
    BIND(void, ubidi_getLogicalMap, void *, int *, int *);
    BIND(void, ubidi_getVisualMap, void *, int *, int *);
    BIND(int, ubidi_getLogicalIndex, void *, int, int *);
    BIND(int, ubidi_getVisualIndex, void *, int, int *);
    BIND(void, ubidi_setClassCallback, void *, Class, const void *, Class *, const void **, int *);
    BIND(void, ubidi_getClassCallback, void *, Class *, const void **);
    BIND(int, ubidi_getCustomizedClass, void *, int);
    BIND(void, ubidi_orderParagraphsLTR, void *, int8_t);
    BIND(int8_t, ubidi_isOrderParagraphsLTR, void *);
    BIND(void, ubidi_setInverse, void *, int8_t);
    BIND(int8_t, ubidi_isInverse, void *);
    BIND(void, ubidi_setReorderingMode, void *, int);
    BIND(int, ubidi_getReorderingMode, void *);
    BIND(void, ubidi_setReorderingOptions, void *, uint32_t);
    BIND(uint32_t, ubidi_getReorderingOptions, void *);
    BIND(int, ubidi_writeReordered, void *, WCHAR *, int, uint16_t, int *);
    BIND(void *, ubiditransform_open, int *);
    BIND(void, ubiditransform_close, void *);
    BIND(uint32_t, ubiditransform_transform, void *, const WCHAR *, int, WCHAR *, int, uint8_t, int, uint8_t,
         int, int, uint32_t, int *);

    _Alignas(8) unsigned char bytes[140];
    memset(bytes, 0xa5, sizeof(bytes));
    WCHAR *text = (WCHAR *)(bytes + 1), *out = (WCHAR *)(bytes + 25);
    int *map = (int *)(bytes + 47), *status = (int *)(bytes + 93);
    int *start = (int *)(bytes + 101), *end = (int *)(bytes + 107);
    memset(status, 0, sizeof(int));
    const WCHAR mixed[] = {'a', 'b', 'c', ' ', 0x05d0, 0x05d1, 0x05d2, 0};
    const WCHAR visual[] = {'a', 'b', 'c', ' ', 0x05d2, 0x05d1, 0x05d0, 0};
    memcpy(text, mixed, sizeof(mixed));
    void *obj = ubidi_openSized(32, 6, status), *line = ubidi_open();
    CHECK(obj && line && !read_int(status));
    ubidi_setInverse(obj, 1);
    CHECK(ubidi_isInverse(obj) && ubidi_getReorderingMode(obj) == 4);
    ubidi_setReorderingMode(obj, 0);
    CHECK(!ubidi_isInverse(obj));
    ubidi_orderParagraphsLTR(obj, 1);
    CHECK(ubidi_isOrderParagraphsLTR(obj));
    ubidi_orderParagraphsLTR(obj, 0);
    ubidi_setReorderingOptions(obj, 3);
    CHECK(ubidi_getReorderingOptions(obj) == 2);
    ubidi_setReorderingOptions(obj, 0);
    ubidi_setPara(obj, text, -1, 254, NULL, status);
    CHECK(!read_int(status) && ubidi_getText(obj) == text && ubidi_getLength(obj) == 7);
    CHECK(ubidi_getProcessedLength(obj) == 7 && ubidi_getResultLength(obj) == 7);
    CHECK(ubidi_getBaseDirection(text, -1) == 0 && ubidi_getDirection(obj) == 2);
    CHECK(ubidi_getParaLevel(obj) == 0 && ubidi_getLevelAt(obj, 4) == 1);
    const uint8_t *levels = ubidi_getLevels(obj, status);
    CHECK(levels && levels[3] == 0 && levels[4] == 1);
    CHECK(ubidi_countRuns(obj, status) == 2 && ubidi_countParagraphs(obj) == 1);
    uint8_t level = 0xff;
    CHECK(ubidi_getParagraph(obj, 5, start, end, &level, status) == 0);
    CHECK(read_int(start) == 0 && read_int(end) == 7 && level == 0);
    ubidi_getParagraphByIndex(obj, 0, start, end, NULL, status);
    CHECK(ubidi_getVisualRun(obj, 1, start, end) == 1 && read_int(start) == 4 && read_int(end) == 3);
    ubidi_getLogicalRun(obj, 4, end, &level);
    CHECK(read_int(end) == 7 && level == 1);
    ubidi_getLogicalMap(obj, map, status);
    CHECK(read_int(map + 4) == 6 && bytes[75] == 0xa5);
    ubidi_getVisualMap(obj, map, status);
    CHECK(read_int(map + 6) == 4 && bytes[75] == 0xa5);
    CHECK(ubidi_getVisualIndex(obj, 4, status) == 6 && ubidi_getLogicalIndex(obj, 6, status) == 4);
    CHECK(ubidi_writeReordered(obj, NULL, 0, 0, status) == 7 && read_int(status) == 15);
    memset(status, 0, sizeof(int));
    CHECK(ubidi_writeReordered(obj, out, 8, 0, status) == 7);
    CHECK(!memcmp(out, visual, sizeof(visual)) && bytes[41] == 0xa5);
    ubidi_setLine(obj, 4, 7, line, status);
    CHECK(!read_int(status) && ubidi_getText(line) == text + 4);
    CHECK(ubidi_writeReordered(line, out, 4, 0, status) == 3);
    CHECK(!memcmp(out, visual + 4, 8));
    ubidi_close(line);

    ubidi_setContext(obj, mixed + 4, 3, NULL, 0, status);
    ubidi_setPara(obj, L"123", -1, 254, NULL, status);
    CHECK(ubidi_getParaLevel(obj) == 1);
    unsigned calls = 0;
    Class prev = NULL;
    const void *ctx = NULL;
    ubidi_setClassCallback(obj, char_class, &calls, &prev, &ctx, status);
    CHECK(!read_int(status) && !prev && !ctx);
    ubidi_getClassCallback(obj, &prev, &ctx);
    CHECK(prev == char_class && ctx == &calls);
    CHECK(ubidi_getCustomizedClass(obj, 'a') == 1 && calls == 1);
    ubidi_setPara(obj, L"aaa", 3, 254, NULL, status);
    CHECK(!read_int(status) && calls >= 4 && ubidi_getParaLevel(obj) == 1);
    ubidi_setClassCallback(obj, NULL, NULL, &prev, &ctx, status);
    CHECK(prev == char_class && ctx == &calls);
    ubidi_close(obj);

    const WCHAR parens[] = {0x05d0, 0x05d1, '(', 0x05d2, ')', 0};
    const WCHAR mirrored[] = {'(', 0x05d2, ')', 0x05d1, 0x05d0, 0};
    memcpy(text, parens, sizeof(parens));
    void *tx = ubiditransform_open(status);
    CHECK(tx && !read_int(status));
    CHECK(ubiditransform_transform(tx, text, -1, out, 6, 0, 0, 0, 1, 1, 0, status) == 5);
    CHECK(!read_int(status) && !memcmp(out, mirrored, sizeof(mirrored)));
    CHECK(ubiditransform_transform(tx, text, -1, out, 2, 0, 0, 0, 1, 0, 0, status) == 0);
    CHECK(read_int(status) == 15);
    ubiditransform_close(tx);
    puts("PASS icu_bidi");
    return 0;
}
