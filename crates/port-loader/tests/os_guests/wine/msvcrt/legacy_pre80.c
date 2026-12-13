// These are project x64 compatibility aliases. Wine builds the old DLLs on
// i386 only. Verify active pre-VC8 descriptors and pointer-width accessors.
#undef _WIN32_WINNT
#include "check.h"

typedef void *(__cdecl *GetData)(void);
typedef struct {
    const char *accessor;
    const char *symbol;
} Pair;
#define PAIR(x) {"__p_" #x, #x}
static const Pair globals[] = {
    PAIR(__argc),    PAIR(__argv),    PAIR(__wargv),  PAIR(__initenv), PAIR(__winitenv), PAIR(__mb_cur_max),
    PAIR(_acmdln),   PAIR(_wcmdln),   PAIR(_commode), PAIR(_daylight), PAIR(_dstbias),   PAIR(_environ),
    PAIR(_wenviron), PAIR(_fmode),    PAIR(_iob),     PAIR(_mbctype),  PAIR(_pctype),    PAIR(_pgmptr),
    PAIR(_pwctype),  PAIR(_timezone), PAIR(_tzname),  PAIR(_wpgmptr)};

static int verify(const WCHAR *name) {
    HMODULE crt = LoadLibraryW(name);
    CHECK(crt);
    for (unsigned i = 0; i < sizeof(globals) / sizeof(*globals); i++) {
        GetData get = (void *)GetProcAddress(crt, globals[i].accessor);
        void *data = (void *)GetProcAddress(crt, globals[i].symbol);
        if (!get || !data || get() != data) {
            fprintf(stderr, "mismatch %s -> %s\n", globals[i].accessor, globals[i].symbol);
            return 1;
        }
    }
    FILE *(__cdecl * create)(void) = (void *)GetProcAddress(crt, "tmpfile");
    int(__cdecl * fileno_)(FILE *) = (void *)GetProcAddress(crt, "_fileno");
    int(__cdecl * mode)(int, int) = (void *)GetProcAddress(crt, "_setmode");
    int(__cdecl * destroy)(FILE *) = (void *)GetProcAddress(crt, "fclose");
    intptr_t(__cdecl * os)(int) = (void *)GetProcAddress(crt, "_get_osfhandle");
    int(__cdecl * tty)(int) = (void *)GetProcAddress(crt, "_isatty");
    int *(__cdecl * error)(void) = (void *)GetProcAddress(crt, "_errno");
    volatile unsigned char **table = (void *)GetProcAddress(crt, "__pioinfo");
    volatile unsigned char *bad = (void *)GetProcAddress(crt, "__badioinfo");
    CHECK(create && fileno_ && mode && destroy && os && tty && error && table && bad);
    CHECK(*(volatile intptr_t *)bad == -1 && bad[8] == 0x80);
    int old = *error();
    *error() = 17;
    CHECK(tty(-1) == 0 && *error() == 17);
    FILE *fp = create();
    CHECK(fp);
    int fd = fileno_(fp);
    CHECK(fd >= 3 && fd < 2048 && table[fd >> 5]);
    volatile unsigned char *info = table[fd >> 5] + 56 * (fd & 31);
    CHECK((info[8] & 0x81) == 1 && *(volatile unsigned *)(info + 12) == 4);
    intptr_t h = os(fd);
    CHECK(h != -1 && *(volatile intptr_t *)info == h && tty(fd) == 0);
    CHECK(mode(fd, 0x40000) == 0x8000);
    CHECK((info[8] & 0x81) == 0x81 && *(volatile unsigned *)(info + 12) == 5);
    CHECK(!destroy(fp));
    CHECK(!info[8] && *(volatile intptr_t *)info == -1);

    GetData times = (void *)GetProcAddress(crt, "_Gettnames");
    void(__cdecl * release)(void *) = (void *)GetProcAddress(crt, "free");
    size_t(__cdecl * format)(char *, size_t, const char *, const int *, void *) =
        (void *)GetProcAddress(crt, "_Strftime");
    CHECK(times && release && format);
    unsigned char *calendar = times();
    CHECK(calendar && !strcmp(*(const char **)calendar, "Sun"));
    CHECK(*(const int *)(calendar + 348) == 1 && *(const int *)(calendar + 352) == -1);
    int tm[9] = {0, 0, 0, 1, 0, 123, 0, 0, 0};
    char result[20];
    CHECK(format(result, sizeof(result), "%a", tm, calendar) == 3 && !strcmp(result, "Sun"));
    release(calendar);
    // Caller-provided pre-80 tables can stop at the narrow data member.
    unsigned char custom[357] = {0};
    const char *day = "Seven";
    memcpy(custom + 1, &day, sizeof(day));
    CHECK(format(result, sizeof(result), "%a", tm, custom + 1) == 5 && !strcmp(result, day));

    int(__cdecl * set_heap)(unsigned) = (void *)GetProcAddress(crt, "_heapset");
    CHECK(set_heap);
    *error() = 0;
    CHECK(set_heap(0x80) == -2 && *error() == 40);
    *error() = old;
    CHECK(FreeLibrary(crt));
    return 0;
}

int main(void) {
    CHECK(!verify(L"msvcrt.dll"));
    CHECK(!verify(L"msvcr70.dll"));
    CHECK(!verify(L"msvcr71.dll"));
    CHECK(!verify(L"msvcrtd.dll"));
    CHECK(!verify(L"msvcrt40.dll"));
    puts("PASS legacy_pre80");
    return 0;
}
