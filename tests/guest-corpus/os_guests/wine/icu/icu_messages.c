// Real Win64 varargs and va_list calls. The first format call consumes
// fourteen 8-byte slots, exercising the stack beyond the ARM fallback array.
#undef _WIN32_WINNT
#include "check.h"
#include <stdarg.h>

#define ICU_FN(ret, name, ...) static ret(__cdecl *name)(__VA_ARGS__)
#define ICU_BIND(name)                             \
    do {                                           \
        name = (void *)GetProcAddress(icu, #name); \
        CHECK(name != NULL);                       \
    } while (0)
typedef struct {
    int line, offset;
    WCHAR before[16], after[16];
} ParseError;
ICU_FN(int, u_formatMessage, const char *, const WCHAR *, int, WCHAR *, int, int *, ...);
ICU_FN(int, u_formatMessageWithError, const char *, const WCHAR *, int, WCHAR *, int, ParseError *, int *,
       ...);
ICU_FN(int, u_vformatMessage, const char *, const WCHAR *, int, WCHAR *, int, va_list, int *);
ICU_FN(int, u_vformatMessageWithError, const char *, const WCHAR *, int, WCHAR *, int, ParseError *, va_list,
       int *);
ICU_FN(void, u_parseMessage, const char *, const WCHAR *, int, const WCHAR *, int, int *, ...);
ICU_FN(void, u_parseMessageWithError, const char *, const WCHAR *, int, const WCHAR *, int, ParseError *,
       int *, ...);
ICU_FN(void, u_vparseMessage, const char *, const WCHAR *, int, const WCHAR *, int, va_list, int *);
ICU_FN(void, u_vparseMessageWithError, const char *, const WCHAR *, int, const WCHAR *, int, va_list,
       ParseError *, int *);
ICU_FN(void *, umsg_open, const WCHAR *, int, const char *, ParseError *, int *);
ICU_FN(void, umsg_close, void *);
ICU_FN(int, umsg_format, const void *, WCHAR *, int, int *, ...);
ICU_FN(int, umsg_vformat, const void *, WCHAR *, int, va_list, int *);
ICU_FN(void, umsg_parse, const void *, const WCHAR *, int, int *, int *, ...);
ICU_FN(void, umsg_vparse, const void *, const WCHAR *, int, int *, va_list, int *);

static const WCHAR pattern[] = L"{0} [{1,number,integer}] [{2,number}]";
static const WCHAR expected[] = L"Tea [-42] [12.5]";
static int format_list(void *fmt, ParseError *pe, WCHAR *out, int *status, ...) {
    va_list args;
    va_start(args, status);
    int n;
    if (fmt)
        n = umsg_vformat(fmt, out, 64, args, status);
    else if (pe)
        n = u_vformatMessageWithError("en_US", pattern, -1, out, 64, pe, args, status);
    else
        n = u_vformatMessage("en_US", pattern, -1, out, 64, args, status);
    va_end(args);
    return n;
}

static void parse_list(void *fmt, ParseError *pe, int *count, int *status, ...) {
    va_list args;
    va_start(args, status);
    if (fmt)
        umsg_vparse(fmt, expected, -1, count, args, status);
    else if (pe)
        u_vparseMessageWithError("en_US", pattern, -1, expected, -1, args, pe, status);
    else
        u_vparseMessage("en_US", pattern, -1, expected, -1, args, status);
    va_end(args);
}

int main(void) {
    HMODULE icu = LoadLibraryW(L"icu.dll");
    CHECK(icu);
    ICU_BIND(u_formatMessage);
    ICU_BIND(u_formatMessageWithError);
    ICU_BIND(u_vformatMessage);
    ICU_BIND(u_vformatMessageWithError);
    ICU_BIND(u_parseMessage);
    ICU_BIND(u_parseMessageWithError);
    ICU_BIND(u_vparseMessage);
    ICU_BIND(u_vparseMessageWithError);
    ICU_BIND(umsg_open);
    ICU_BIND(umsg_close);
    ICU_BIND(umsg_format);
    ICU_BIND(umsg_vformat);
    ICU_BIND(umsg_parse);
    ICU_BIND(umsg_vparse);

    int err = 0;
    BYTE storage[132];
    WCHAR *out = (WCHAR *)(storage + 1);
    ParseError pe = {0};
    int n = u_formatMessage("en_US", L"{7}{6}{5}{4}{3}{2}{1}{0}", -1, out, 64, &err, L"A", L"B", L"C", L"D",
                            L"E", L"F", L"G", L"H");
    CHECK(n == 8 && err <= 0 && !memcmp(out, L"HGFEDCBA", 18));
    void *fmt = umsg_open(pattern, -1, "en_US", NULL, &err);
    CHECK(fmt && err <= 0);
    for (int i = 0; i < 6; ++i) {
        memset(storage, 0xa5, sizeof(storage));
        err = 0;
        if (i == 0)
            n = u_formatMessage("en_US", pattern, -1, out, 64, &err, L"Tea", -42, 12.5);
        else if (i == 1)
            n = u_formatMessageWithError("en_US", pattern, -1, out, 64, &pe, &err, L"Tea", -42, 12.5);
        else if (i == 2)
            n = umsg_format(fmt, out, 64, &err, L"Tea", -42, 12.5);
        else
            n = format_list(i == 5 ? fmt : NULL, i == 4 ? &pe : NULL, out, &err, L"Tea", -42, 12.5);
        CHECK(err <= 0 && n == 16 && !memcmp(out, expected, sizeof(expected)));
        CHECK(storage[0] == 0xa5 && storage[1 + sizeof(expected)] == 0xa5);

        BYTE one[16], two[16], three[16];
        memset(one, 0xa5, sizeof(one));
        memset(two, 0xa5, sizeof(two));
        memset(three, 0xa5, sizeof(three));
        int count = 0, integer = 0;
        double fraction = 0;
        WCHAR *s = (WCHAR *)(one + 1);
        int *b = (int *)(two + 1);
        double *c = (double *)(three + 1);
        err = 0;
        if (i == 0)
            u_parseMessage("en_US", pattern, -1, out, n, &err, s, b, c);
        else if (i == 1)
            u_parseMessageWithError("en_US", pattern, -1, out, n, &pe, &err, s, b, c);
        else if (i == 2)
            umsg_parse(fmt, out, n, &count, &err, s, b, c);
        else
            parse_list(i == 5 ? fmt : NULL, i == 4 ? &pe : NULL, &count, &err, s, b, c);
        memcpy(&integer, two + 1, sizeof(integer));
        memcpy(&fraction, three + 1, sizeof(fraction));
        CHECK(err <= 0 && !memcmp(one + 1, L"Tea", 8) && integer == -42 && fraction == 12.5);
        CHECK(count == ((i == 2 || i == 5) ? 3 : 0));
        CHECK(one[0] == 0xa5 && two[0] == 0xa5 && three[0] == 0xa5);
        CHECK(one[9] == 0xa5 && two[5] == 0xa5 && three[9] == 0xa5);
    }
    err = 0;
    n = umsg_format(fmt, NULL, 0, &err, L"Tea", -42, 12.5);
    CHECK(n == 16 && err == 15);
    umsg_close(fmt);

    err = 0;
    pe.offset = -1;
    n = u_formatMessageWithError("en_US", L"broken {", -1, out, 64, &pe, &err);
    CHECK(n == -1 && err == 0x10109 && pe.offset == 0);
    err = 0;
    n = u_formatMessage("en_US", L"{0}", -1, out, 64, &err, (WCHAR *)NULL);
    CHECK(n == -1 && err == 1);
    CHECK(FreeLibrary(icu));
    puts("PASS icu_messages");
    return 0;
}
