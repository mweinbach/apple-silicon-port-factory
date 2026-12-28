// Exercise the public Win64 MSVCR80 to MSVCR120 compatibility surface.
#undef _WIN32_WINNT
#include "check.h"
#include <signal.h>

typedef unsigned(__cdecl *SetBehavior)(unsigned, unsigned);
typedef void(__cdecl *Invalid)(const wchar_t *, const wchar_t *, const wchar_t *, unsigned, uintptr_t);
typedef Invalid(__cdecl *SetInvalid)(Invalid);
typedef int(__cdecl *Narrow)(int *, char ***, char ***, int, const int *);
typedef int(__cdecl *Wide)(int *, wchar_t ***, wchar_t ***, int, const int *);
typedef int(__cdecl *GetWord)(unsigned *);
typedef unsigned *(__cdecl *WordAddress)(void);
typedef void *(__cdecl *Transform)(void *);
typedef void *(__cdecl *EncodedNull)(void);
typedef void(__cdecl *Disposition)(int);

static volatile int process_calls, thread_calls, bad_args, signal_seen;

static void __cdecl saw_signal(int sig) {
    signal_seen += sig;
}

static void __cdecl process_handler(const wchar_t *expr, const wchar_t *fn, const wchar_t *file,
                                    unsigned line, uintptr_t reserved) {
    if (expr || fn || file || line || reserved)
        ++bad_args;
    ++process_calls;
}

static void __cdecl thread_handler(const wchar_t *expr, const wchar_t *fn, const wchar_t *file, unsigned line,
                                   uintptr_t reserved) {
    (void)expr;
    (void)fn;
    (void)file;
    (void)line;
    (void)reserved;
    ++thread_calls;
}

static int check_startup(HMODULE crt, SetInvalid set_tls) {
#define CHECK_SLOT(type, name)                                                       \
    do {                                                                             \
        type *slot = (void *)GetProcAddress(crt, #name);                             \
        type *(__cdecl * address)(void) = (void *)GetProcAddress(crt, "__p_" #name); \
        CHECK(slot && address && address() == slot);                                 \
    } while (0)
    CHECK_SLOT(int, __argc);
    CHECK_SLOT(char **, __argv);
    CHECK_SLOT(wchar_t **, __wargv);
    CHECK_SLOT(char **, __initenv);
    CHECK_SLOT(wchar_t **, __winitenv);
    CHECK_SLOT(char **, _environ);
    CHECK_SLOT(wchar_t **, _wenviron);
    CHECK_SLOT(char *, _acmdln);
    CHECK_SLOT(wchar_t *, _wcmdln);
    CHECK_SLOT(char *, _pgmptr);
    CHECK_SLOT(wchar_t *, _wpgmptr);
    CHECK_SLOT(int, _fmode);
    CHECK_SLOT(int, _commode);
    CHECK_SLOT(int, _daylight);
    CHECK_SLOT(long, _dstbias);
    CHECK_SLOT(long, _timezone);
    CHECK_SLOT(char *, _tzname);
#undef CHECK_SLOT

    int *count = (void *)GetProcAddress(crt, "__argc");
    char ***args = (void *)GetProcAddress(crt, "__argv");
    wchar_t ***wargs = (void *)GetProcAddress(crt, "__wargv");
    char ***environment = (void *)GetProcAddress(crt, "_environ");
    wchar_t ***wenvironment = (void *)GetProcAddress(crt, "_wenviron");
    Narrow get = (void *)GetProcAddress(crt, "__getmainargs");
    Wide wget = (void *)GetProcAddress(crt, "__wgetmainargs");
    SetInvalid set_invalid = (void *)GetProcAddress(crt, "_set_invalid_parameter_handler");
    Invalid(__cdecl * get_invalid)(void) = (void *)GetProcAddress(crt, "_get_invalid_parameter_handler");
    int(__cdecl * query)(void) = (void *)GetProcAddress(crt, "?_query_new_mode@@YAHXZ");
    int(__cdecl * set)(int) = (void *)GetProcAddress(crt, "?_set_new_mode@@YAHH@Z");
    int(__cdecl * get_fmode)(int *) = (void *)GetProcAddress(crt, "_get_fmode");
    int(__cdecl * set_fmode)(int) = (void *)GetProcAddress(crt, "_set_fmode");
    int *mode_slot = (void *)GetProcAddress(crt, "_fmode");
    int(__cdecl * putws)(const wchar_t *) = (void *)GetProcAddress(crt, "_cputws");
    char *(__cdecl * cgets)(char *) = (void *)GetProcAddress(crt, "_cgets");
    wchar_t *(__cdecl * cgetws)(wchar_t *) = (void *)GetProcAddress(crt, "_cgetws");
    int(__cdecl * cgets_s)(char *, size_t, size_t *) = (void *)GetProcAddress(crt, "_cgets_s");
    int(__cdecl * cgetws_s)(wchar_t *, size_t, size_t *) = (void *)GetProcAddress(crt, "_cgetws_s");
    Disposition(__cdecl * install)(int, Disposition) = (void *)GetProcAddress(crt, "signal");
    int(__cdecl * send)(int) = (void *)GetProcAddress(crt, "raise");
    CHECK(count && args && wargs && environment && wenvironment);
    CHECK(get && wget && set_invalid && get_invalid && query && set && get_fmode && putws);
    CHECK(cgets && cgetws && cgets_s && cgetws_s && install && send);
    CHECK(GetProcAddress(crt, "_assert") && GetProcAddress(crt, "_wassert"));
    CHECK(GetProcAddress(crt, "abort"));
    Invalid old = set_invalid(process_handler), saved_local = set_tls(thread_handler);
    CHECK(get_invalid() == process_handler);
    process_calls = thread_calls = bad_args = 0;
    int n = -1, mode = 2, saved = query();
    char **a = NULL, **env = NULL;
    wchar_t **w = NULL, **wenv = NULL;
    CHECK(get(&n, &a, &env, 0, &mode) == 0 && query() == saved);
    CHECK(n > 0 && n == *count && a == *args && a[0] && !a[n] && env == *environment);
    CHECK(wget(&n, &w, &wenv, 0, &mode) == 0 && query() == saved);
    CHECK(n == *count && w == *wargs && w[0] && !w[n] && wenv == *wenvironment);
    CHECK(set(-1) == -1 && query() == saved);
    CHECK(set_fmode && mode_slot);
    int previous_mode = *mode_slot, wide_mode = 0;
    CHECK(!set_fmode(0x10000) && *mode_slot == 0x10000);
    CHECK(!get_fmode(&wide_mode) && wide_mode == *mode_slot);
    *mode_slot = previous_mode;
    CHECK(get_fmode(NULL) == 22);
    CHECK(putws(NULL) == -1);
    CHECK(cgets(NULL) == NULL && cgetws(NULL) == NULL);
    unsigned char bytes[4] = {0x5a, 0x5a, 0x5a, 0x5a};
    unsigned char read[10];
    memset(read, 0x55, sizeof(read));
    CHECK(cgets_s((char *)bytes, 0, (size_t *)(read + 1)) == 22);
    CHECK(cgetws_s((wchar_t *)(bytes + 1), 1, NULL) == 22);
    CHECK(bytes[0] == 0x5a && !bytes[1] && !bytes[2] && bytes[3] == 0x5a);
    for (int i = 0; i < 10; ++i)
        CHECK(read[i] == 0x55);
    bytes[1] = bytes[2] = 0x5a;
    CHECK(cgetws_s((wchar_t *)(bytes + 1), 1, (size_t *)(read + 1)) == 0);
    CHECK(read[0] == 0x55 && read[9] == 0x55);
    for (int i = 1; i < 9; ++i)
        CHECK(!read[i]);
    CHECK(bytes[0] == 0x5a && !bytes[1] && !bytes[2] && bytes[3] == 0x5a);
    CHECK(install(-1, SIG_DFL) == SIG_ERR && send(7) == -1);
    signal_seen = 0;
    Disposition saved_signal = install(SIGILL, saw_signal);
    CHECK(saved_signal != SIG_ERR && send(SIGILL) == 0 && signal_seen == SIGILL);
    CHECK(install(SIGILL, SIG_IGN) == SIG_DFL && send(SIGILL) == 0);
    CHECK(install(SIGILL, saved_signal) == SIG_IGN && signal_seen == SIGILL);
    CHECK(set_tls(saved_local) == thread_handler && set_invalid(old) == process_handler);
    CHECK(process_calls == 11 && thread_calls == 0 && bad_args == 0);
    return 0;
}

static int check_version_slots(HMODULE crt) {
    HMODULE plain = LoadLibraryW(L"msvcrt.dll");
    OSVERSIONINFOW os = {0};
    os.dwOSVersionInfoSize = sizeof(os);
    CHECK(plain && GetVersionExW(&os));
    const struct {
        const char *data, *access, *read;
        unsigned expected;
    } fields[] = {
        {"_osplatform", "__p__osplatform", "_get_osplatform", os.dwPlatformId},
        {"_osver", "__p__osver", "_get_osver", os.dwBuildNumber},
        {"_winmajor", "__p__winmajor", "_get_winmajor", os.dwMajorVersion},
        {"_winminor", "__p__winminor", "_get_winminor", os.dwMinorVersion},
        {"_winver", "__p__winver", "_get_winver", (os.dwMajorVersion << 8) | os.dwMinorVersion},
    };
    for (size_t i = 0; i < sizeof(fields) / sizeof(fields[0]); i++) {
        unsigned *slot = (void *)GetProcAddress(crt, fields[i].data);
        unsigned *other = (void *)GetProcAddress(plain, fields[i].data);
        WordAddress addr = (void *)GetProcAddress(crt, fields[i].access);
        GetWord get = (void *)GetProcAddress(crt, fields[i].read);
        CHECK(slot && other && slot != other && addr && get && addr() == slot);
        CHECK(*slot == fields[i].expected && *other == fields[i].expected);
        unsigned char bytes[6] = {0xf5, 0, 0, 0, 0, 0xf5};
        unsigned copy = 0;
        *slot = 0x80000011u;
        int result = get((unsigned *)(bytes + 1));
        unsigned unmodified = *other;
        *slot = fields[i].expected;
        memcpy(&copy, bytes + 1, sizeof(copy));
        CHECK(!result && copy == 0x80000011u && unmodified == fields[i].expected);
        CHECK(bytes[0] == 0xf5 && bytes[5] == 0xf5);
    }
    CHECK(FreeLibrary(plain));
    return 0;
}

static int check_pointers(HMODULE crt, unsigned version) {
    if (version <= 100) {
        EncodedNull encoded_null = (void *)GetProcAddress(crt, "_encoded_null");
        CHECK(encoded_null && DecodePointer(encoded_null()) == NULL);
        if (version < 100) {
            Transform encode = (void *)GetProcAddress(crt, "_encode_pointer");
            Transform decode = (void *)GetProcAddress(crt, "_decode_pointer");
            unsigned char bytes[3] = {0x7c, 0x5a, 0x1b};
            CHECK(encode && decode && encode(NULL) == encoded_null());
            CHECK(decode(encode(bytes + 1)) == bytes + 1);
            CHECK(DecodePointer(encode(bytes + 1)) == bytes + 1);
            CHECK(decode(EncodePointer(bytes + 1)) == bytes + 1);
            CHECK(bytes[0] == 0x7c && bytes[1] == 0x5a && bytes[2] == 0x1b);
        }
    }
    if (version <= 90) {
        int(__cdecl * get_app)(void) = (void *)GetProcAddress(crt, "__get_app_type");
        void(__cdecl * set_app)(int) = (void *)GetProcAddress(crt, "__set_app_type");
        CHECK(get_app && set_app);
        int old = get_app();
        set_app(2);
        CHECK(get_app() == 2);
        set_app(1);
        CHECK(get_app() == 1);
        set_app(old);
        CHECK(get_app() == old);
        WordAddress amount = (void *)GetProcAddress(crt, "__p__amblksiz");
        int(__cdecl * get_amount)(size_t *) = (void *)GetProcAddress(crt, "_get_amblksiz");
        CHECK(amount && get_amount && amount());
        unsigned *slot = amount();
        unsigned saved = *slot;
        unsigned char bytes[10];
        memset(bytes, 0xff, sizeof(bytes));
        *slot = 0x80000023u;
        int rc = get_amount((size_t *)(bytes + 1));
        *slot = saved;
        size_t width = 0;
        memcpy(&width, bytes + 1, sizeof(width));
        CHECK(rc == 0 && width == 0x80000023u && bytes[0] == 0xff && bytes[9] == 0xff);
    }
    return 0;
}

int main(void) {
    HMODULE ucrt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(ucrt);
    SetInvalid set_tls = (void *)GetProcAddress(ucrt, "_set_thread_local_invalid_parameter_handler");
    CHECK(set_tls);
    const wchar_t *names[] = {L"msvcr80.dll", L"msvcr90.dll", L"msvcr100.dll", L"msvcr110.dll",
                              L"msvcr120.dll"};
    HMODULE modules[5];
    SetBehavior set[5];
    unsigned saved[5];
    for (unsigned i = 0; i < 5; i++) {
        modules[i] = LoadLibraryW(names[i]);
        CHECK(modules[i]);
        set[i] = (void *)GetProcAddress(modules[i], "_set_abort_behavior");
        CHECK(set[i]);
        saved[i] = set[i](0x80000000u | i, 0xffffffffu);
        CHECK(saved[i] == 3);
        CHECK(check_startup(modules[i], set_tls) == 0);
        CHECK(check_pointers(modules[i], 80 + i * 10) == 0);
    }
    CHECK(check_version_slots(modules[0]) == 0);
    Disposition volatile *aexit80 = (void *)GetProcAddress(modules[0], "_aexit_rtn");
    Disposition volatile *aexit90 = (void *)GetProcAddress(modules[1], "_aexit_rtn");
    CHECK(aexit80 && aexit90 && aexit80 != aexit90);
    Disposition previous80 = *aexit80, previous90 = *aexit90;
    CHECK(previous80 && previous90 && previous80 != saw_signal && previous90 != saw_signal);
    // Both slots are writable. Do not call the terminal routines here.
    *aexit80 = saw_signal;
    int isolated80 = *aexit80 == saw_signal && *aexit90 == previous90;
    *aexit80 = previous80;
    *aexit90 = saw_signal;
    int isolated90 = *aexit90 == saw_signal && *aexit80 == previous80;
    *aexit90 = previous90;
    CHECK(isolated80 && isolated90 && *aexit80 == previous80 && *aexit90 == previous90);
    for (unsigned i = 0; i < 5; i++) {
        CHECK(set[i](3, 3) == (0x80000000u | i));
        CHECK(set[i](saved[i], 0xffffffffu) == (0x80000000u | i | 3));
        CHECK(FreeLibrary(modules[i]));
    }
    CHECK(FreeLibrary(ucrt));
    puts("PASS legacy_versions");
    return 0;
}
