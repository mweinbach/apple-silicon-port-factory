#undef _WIN32_WINNT
#include "check.h"

typedef void(__cdecl *invalid_handler)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned,
                                       uintptr_t);
static int(__cdecl *config)(int);
static int(__cdecl *getmb)(void);
static int(__cdecl *setmb)(int);
static int(__cdecl *getcp)(void);
static int(__cdecl *getcollate)(void);
static int(__cdecl *maxbytes)(void);
static void(__cdecl *enter)(void);
static void(__cdecl *leave)(void);
static char *(__cdecl *choose)(int, const char *);
static const unsigned short *(__cdecl *flag_table)(void);
static unsigned char *(__cdecl *mbflags)(void);
static unsigned char *(__cdecl *mbmap)(void);
static double(__cdecl *number)(const char *, char **);
static volatile unsigned bad;
static void __cdecl invalid(const wchar_t *e, const wchar_t *fn, const wchar_t *file, unsigned l,
                            uintptr_t p) {
    (void)e;
    (void)fn;
    (void)file;
    (void)l;
    (void)p;
    if (config(0) == 1)
        ++bad;
}

static DWORD WINAPI update_global(LPVOID gate) {
    if (!SetEvent(gate))
        return 10;
    enter();
    if (config(0) != 2 || getcp() || getcollate() || getmb() != 1252 || maxbytes() != 1) {
        leave();
        return 11;
    }
    char *end = NULL;
    if (number("1,5", &end) != 1.0 || !end || *end != ',') {
        leave();
        return 12;
    }
    if (!choose(0, ".UTF8") || setmb(-4) || getmb() != 65001) {
        leave();
        return 13;
    }
    leave();
    return 0;
}

int main(void) {
    HMODULE ucrt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(ucrt);
#define GET(n) (void *)GetProcAddress(ucrt, n)
    config = GET("_configthreadlocale");
    getmb = GET("_getmbcp");
    setmb = GET("_setmbcp");
    getcp = GET("___lc_codepage_func");
    getcollate = GET("___lc_collate_cp_func");
    maxbytes = GET("___mb_cur_max_func");
    enter = GET("_lock_locales");
    leave = GET("_unlock_locales");
    choose = GET("setlocale");
    flag_table = GET("__pctype_func");
    mbflags = GET("__p__mbctype");
    mbmap = GET("__p__mbcasemap");
    number = GET("strtod");
    wchar_t *(__cdecl * wide_choose)(int, const wchar_t *) = GET("_wsetlocale");
    void *(__cdecl * take_locale)(void) = GET("_get_current_locale");
    void(__cdecl * drop_locale)(void *) = GET("_free_locale");
    int(__cdecl * mbmax)(void *) = GET("___mb_cur_max_l_func");
    int(__cdecl * lead)(unsigned, void *) = GET("_ismbblead_l");
    int *(__cdecl * crt_errno)(void) = GET("_errno");
    invalid_handler(__cdecl * set_handler)(invalid_handler) =
        GET("_set_thread_local_invalid_parameter_handler");
    CHECK(config && getmb && setmb && getcp && getcollate && maxbytes && enter && leave);
    CHECK(choose && flag_table && mbflags && mbmap && number && wide_choose);
    CHECK(take_locale && drop_locale && mbmax && lead && crt_errno && set_handler);

    CHECK(config(0) == 2 && choose(0, "C") && !setmb(1252));
    const unsigned char *saved_flags = mbflags(), *saved_case = mbmap();
    CHECK(config(1) == 2 && config(0) == 1);
    CHECK(mbflags() != saved_flags && mbmap() != saved_case);
    CHECK(choose(0, "de-DE") && wide_choose(2, L"ja-JP"));
    CHECK(getcp() == 932 && getcollate() == 1252 && maxbytes() == 2);
    CHECK((flag_table()[0x82] & 0x8000) && !lead(0x82, NULL));
    CHECK(!setmb(-4) && getmb() == 932 && lead(0x82, NULL));
    CHECK((mbflags()[0x83] & 4) && !(saved_flags[0x83] & 4));
    CHECK(mbmap()['A'] == 'a' && saved_case['a'] == 'A');
    void *snapshot = take_locale();
    CHECK(snapshot && mbmax(snapshot) == 2);
    invalid_handler saved = set_handler(invalid);
    CHECK(config(123) == -1 && *crt_errno() == 22 && bad == 1 && config(0) == 1);
    CHECK(set_handler(saved) == invalid);
    HANDLE gate = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(gate);
    enter();
    enter();
    HANDLE worker = CreateThread(NULL, 0, update_global, gate, 0, NULL);
    CHECK(worker && WaitForSingleObject(gate, 5000) == WAIT_OBJECT_0);
    leave();
    CHECK(WaitForSingleObject(worker, 0) == WAIT_TIMEOUT);
    leave();
    CHECK(WaitForSingleObject(worker, 5000) == WAIT_OBJECT_0);
    DWORD status = 99;
    CHECK(GetExitCodeThread(worker, &status) && !status);
    CHECK(CloseHandle(worker) && CloseHandle(gate));
    char *end = NULL;
    CHECK(number("1,5", &end) == 1.5 && end && !*end);
    CHECK(config(1) == 1 && getcp() == 932 && getmb() == 932);
    CHECK(config(2) == 1 && getcp() == 65001 && getmb() == 65001 && maxbytes() == 4);
    CHECK(mbflags() == saved_flags && mbmap() == saved_case);
    CHECK(mbmax(snapshot) == 2 && lead(0x82, snapshot));
    drop_locale(snapshot);
    puts("PASS ucrt_locale");
    return 0;
}
