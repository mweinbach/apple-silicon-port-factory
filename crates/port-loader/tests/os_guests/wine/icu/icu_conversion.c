#undef _WIN32_WINNT
#include "check.h"

/* Windows x64 ICU C ABI, resolved only through the guest's export table. */
typedef struct {
    uint16_t size;
    int8_t flush;
    void *converter;
    const char *source, *source_limit;
    uint16_t *target;
    const uint16_t *target_limit;
    int32_t *offsets;
} ToArgs;
_Static_assert(sizeof(ToArgs) == 56, "UConverterToUnicodeArgs");

typedef struct {
    uint16_t size;
    int8_t flush;
    void *converter;
    const uint16_t *source, *source_limit;
    char *target;
    const char *target_limit;
    int32_t *offsets;
} FromArgs;
_Static_assert(sizeof(FromArgs) == 56, "UConverterFromUnicodeArgs");

typedef void(__cdecl *FromCallback)(const void *, FromArgs *, const uint16_t *, int32_t, int32_t, int32_t,
                                    int32_t *);
typedef void(__cdecl *ToCallback)(const void *, ToArgs *, const char *, int32_t, int32_t, int32_t *);
static void *(__cdecl *ucnv_open)(const char *, int32_t *);
static void(__cdecl *ucnv_close)(void *);
static void(__cdecl *ucnv_convertEx)(void *, void *, char **, const char *, const char **, const char *,
                                     uint16_t *, uint16_t **, uint16_t **, const uint16_t *, int8_t, int8_t,
                                     int32_t *);
static void(__cdecl *ucnv_setToUCallBack)(void *, ToCallback, const void *, ToCallback *, const void **,
                                          int32_t *);
static void(__cdecl *ucnv_getToUCallBack)(const void *, ToCallback *, const void **);
static void(__cdecl *ucnv_cbToUWriteUChars)(ToArgs *, const uint16_t *, int32_t, int32_t, int32_t *);
static int32_t(__cdecl *ucnv_toUChars)(void *, uint16_t *, int32_t, const char *, int32_t, int32_t *);
static void(__cdecl *ucnv_setFromUCallBack)(void *, FromCallback, const void *, FromCallback *, const void **,
                                            int32_t *);
static void(__cdecl *ucnv_cbFromUWriteBytes)(FromArgs *, const char *, int32_t, int32_t, int32_t *);
static int32_t(__cdecl *ucnv_fromUChars)(void *, char *, int32_t, const uint16_t *, int32_t, int32_t *);
static const char *(__cdecl *ucnv_getName)(const void *, int32_t *);
static int seen, closed, invalid, from_seen, from_closed;
static const uint16_t replacement = 0x2603;

static void __cdecl on_bad_byte(const void *context, ToArgs *args, const char *bytes, int32_t size,
                                int32_t reason, int32_t *err) {
    if (context != &replacement)
        ++invalid;
    if (reason == 4)
        ++closed; /* UCNV_CLOSE */
    if (reason > 2)
        return;
    if (args->size != sizeof(ToArgs) || !args->converter || *err <= 0 || size != 1 ||
        (uint8_t)bytes[0] != 0xff)
        ++invalid;
    ++seen;
    *err = 0;
    ucnv_cbToUWriteUChars(args, &replacement, 1, 0, err);
}

static void __cdecl on_bad_word(const void *context, FromArgs *args, const uint16_t *units, int32_t size,
                                int32_t point, int32_t reason, int32_t *err) {
    if (context != &replacement)
        ++invalid;
    if (reason == 4)
        ++from_closed;
    if (reason > 2)
        return;
    if (args->size != sizeof(FromArgs) || !args->converter || *err <= 0 || size != 2 || units[0] != 0xd83d ||
        units[1] != 0xde00 || point != 0x1f600 || reason != 0)
        ++invalid;
    ++from_seen;
    *err = 0;
    const char *name = ucnv_getName(args->converter, err);
    if (*err > 0 || !name || strcmp(name, "US-ASCII") != 0)
        ++invalid;
    ucnv_cbFromUWriteBytes(args, "?", 1, 0, err);
}

int main(void) {
    HMODULE icu = LoadLibraryA("icu.dll");
    CHECK(icu);
#define GET(name)                                  \
    do {                                           \
        name = (void *)GetProcAddress(icu, #name); \
        CHECK(name);                               \
    } while (0)
    GET(ucnv_open);
    GET(ucnv_close);
    GET(ucnv_convertEx);
    GET(ucnv_setToUCallBack);
    GET(ucnv_getToUCallBack);
    GET(ucnv_cbToUWriteUChars);
    GET(ucnv_toUChars);
    GET(ucnv_setFromUCallBack);
    GET(ucnv_cbFromUWriteBytes);
    GET(ucnv_fromUChars);
    GET(ucnv_getName);
#undef GET

    int32_t err = 0;
    void *utf = ucnv_open("UTF-8", &err);
    void *latin = ucnv_open("ISO-8859-1", &err);
    CHECK(err <= 0 && utf && latin);
    const char input[] = {(char)0xe9, 'Z'};
    const char *src = input;
    char out[8] = {0}, *dst = out;
    uint16_t pivot[8], *ps = pivot, *pt = pivot;
    ucnv_convertEx(utf, latin, &dst, out + sizeof(out), &src, input + 2, pivot, &ps, &pt, pivot + 8, 1, 1,
                   &err);
    CHECK(err <= 0 && src == input + 2 && dst == out + 3);
    CHECK(memcmp(out, "\xc3\xa9Z", 3) == 0);
    CHECK(ps >= pivot && ps <= pt && pt <= pivot + 8);
    ucnv_convertEx(utf, latin, &dst, out + sizeof(out), &src, input + 2, NULL, NULL, NULL, NULL, 1, 0, &err);
    CHECK(err == 1); /* No external pivot buffer with flush false. */
    ucnv_close(latin);

    err = 0;
    ToCallback old = NULL, actual = NULL;
    const void *oldcontext = NULL, *ctx = NULL;
    ucnv_setToUCallBack(utf, on_bad_byte, &replacement, &old, &oldcontext, &err);
    CHECK(err <= 0 && old);
    ucnv_getToUCallBack(utf, &actual, &ctx);
    CHECK(actual == on_bad_byte && ctx == &replacement);
    uint16_t restored[4] = {0};
    const char bad[] = {(char)0xff, 'A'};
    CHECK(ucnv_toUChars(utf, restored, 4, bad, 2, &err) == 2);
    CHECK(err <= 0 && restored[0] == replacement && restored[1] == 'A' && restored[2] == 0);
    ucnv_close(utf);
    CHECK(seen == 1 && closed == 1 && invalid == 0);

    /* An action returned by the getter must itself be a callable Win64 entry. */
    utf = ucnv_open("UTF-8", &err);
    CHECK(err <= 0 && utf);
    ucnv_setToUCallBack(utf, old, oldcontext, NULL, NULL, &err);
    CHECK(err <= 0 && ucnv_toUChars(utf, restored, 4, bad, 2, &err) == 2);
    CHECK(err <= 0 && restored[0] == 0xfffd && restored[1] == 'A' && restored[2] == 0);
    ucnv_close(utf);

    /* Exercise the other callback signature, including stack args 5, 6 and 7. */
    void *ascii = ucnv_open("US-ASCII", &err);
    CHECK(err <= 0 && ascii);
    ucnv_setFromUCallBack(ascii, on_bad_word, &replacement, NULL, NULL, &err);
    CHECK(err <= 0);
    const uint16_t letters[] = {'A', 0xd83d, 0xde00, 'Z'};
    CHECK(ucnv_fromUChars(ascii, out, sizeof(out), letters, 4, &err) == 3);
    CHECK(err <= 0 && memcmp(out, "A?Z", 4) == 0);
    ucnv_close(ascii);
    CHECK(from_seen == 1 && from_closed == 1 && invalid == 0);
    puts("PASS icu_conversion");
    return 0;
}
