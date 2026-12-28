#undef _WIN32_WINNT
#include "check.h"

typedef int(__cdecl *GetArgs)(int *, char ***, char ***, int, const int *);
typedef int(__cdecl *GetWideArgs)(int *, wchar_t ***, wchar_t ***, int, const int *);
typedef void(__cdecl *GetEnv)(char ***);
typedef void(__cdecl *GetWideEnv)(wchar_t ***);
typedef int(__cdecl *GetVersionWord)(unsigned int *);
typedef int(__cdecl *QueryMode)(void);
typedef int(__cdecl *SetMode)(int);

static int check_versions(HMODULE crt) {
    OSVERSIONINFOW os = {0};
    os.dwOSVersionInfoSize = sizeof(os);
    CHECK(GetVersionExW(&os));
    const struct {
        const char *slot;
        const char *getter;
        DWORD actual;
    } fields[] = {
        {"_winmajor", "_get_winmajor", os.dwMajorVersion},
        {"_winminor", "_get_winminor", os.dwMinorVersion},
        {"_osver", "_get_osver", os.dwBuildNumber},
        {"_osplatform", "_get_osplatform", os.dwPlatformId},
    };
    for (unsigned int i = 0; i < sizeof(fields) / sizeof(fields[0]); ++i) {
        unsigned int *slot = (void *)GetProcAddress(crt, fields[i].slot);
        GetVersionWord get = (void *)GetProcAddress(crt, fields[i].getter);
        CHECK(slot && get && *slot == fields[i].actual);
        uint64_t word = UINT64_MAX;
        CHECK(!get((unsigned int *)((BYTE *)&word + 1)));
        CHECK(word == (UINT64_C(0xffffff00000000ff) | (uint64_t)*slot << 8));
    }
    DWORD *ver = (void *)GetProcAddress(crt, "_winver");
    CHECK(ver && *ver == ((os.dwMajorVersion << 8) | os.dwMinorVersion));
    return 0;
}

int main(void) {
    HMODULE crt = LoadLibraryW(L"msvcrt.dll");
    CHECK(crt && !check_versions(crt));
    int *count = (void *)GetProcAddress(crt, "__argc");
    char ***args = (void *)GetProcAddress(crt, "__argv");
    wchar_t ***wargs = (void *)GetProcAddress(crt, "__wargv");
    char ***vars = (void *)GetProcAddress(crt, "_environ");
    wchar_t ***wvars = (void *)GetProcAddress(crt, "_wenviron");
    char ***initial = (void *)GetProcAddress(crt, "__initenv");
    wchar_t **command = (void *)GetProcAddress(crt, "_wcmdln");
    char **exe = (void *)GetProcAddress(crt, "_pgmptr");
    CHECK(count && *count > 0 && args && *args && (*args)[0] && !(*args)[*count]);
    CHECK(wargs && *wargs && (*wargs)[0] && !(*wargs)[*count]);
    CHECK(vars && *vars && wvars && initial && *initial);
    CHECK(command && *command && !wcscmp(*command, GetCommandLineW()));
    CHECK(exe && *exe && **exe);
    int(__cdecl * get_exe)(char **) = (void *)GetProcAddress(crt, "_get_pgmptr");
    int(__cdecl * get_wexe)(wchar_t **) = (void *)GetProcAddress(crt, "_get_wpgmptr");
    wchar_t **wide_exe = (void *)GetProcAddress(crt, "_wpgmptr");
    char *program = NULL;
    wchar_t *wide_program = NULL;
    CHECK(get_exe && get_wexe && wide_exe && *wide_exe);
    CHECK(!get_exe(&program) && program == *exe);
    CHECK(!get_wexe(&wide_program) && wide_program == *wide_exe);
    int(__cdecl * get_file_mode)(int *) = (void *)GetProcAddress(crt, "_get_fmode");
    SetMode set_file_mode = (void *)GetProcAddress(crt, "_set_fmode");
    int *file_mode = (void *)GetProcAddress(crt, "_fmode");
    int old_mode = 0;
    CHECK(file_mode && get_file_mode && set_file_mode);
    CHECK(!get_file_mode(&old_mode) && old_mode == *file_mode);
    printf("legacy_startup initial _fmode = 0x%x\n", (unsigned int)old_mode);
    CHECK(!set_file_mode(0x4000) && *file_mode == 0x4000);
    CHECK(!set_file_mode(0x8000) && *file_mode == 0x8000);
    CHECK(set_file_mode(0) == 22 && *file_mode == 0x8000);
    // MinGW startup may write 0 through __p__fmode(). This is valid raw
    // storage, although _set_fmode accepts only O_TEXT or O_BINARY.
    if (old_mode == 0x4000 || old_mode == 0x8000)
        CHECK(!set_file_mode(old_mode));
    else
        *file_mode = old_mode;
    int restored = -1;
    CHECK(!get_file_mode(&restored) && restored == old_mode);
    GetArgs get = (void *)GetProcAddress(crt, "__getmainargs");
    GetWideArgs wget = (void *)GetProcAddress(crt, "__wgetmainargs");
    GetEnv get_env = (void *)GetProcAddress(crt, "_get_environ");
    GetWideEnv get_wenv = (void *)GetProcAddress(crt, "_get_wenviron");
    int(__cdecl * set_env)(const char *) = (void *)GetProcAddress(crt, "_putenv");
    int(__cdecl * set_wenv)(const wchar_t *) = (void *)GetProcAddress(crt, "_wputenv");
    CHECK(get && wget && get_env && get_wenv && set_env && set_wenv);
    int mode = 0, n = -1;
    char **a = NULL, **e = NULL;
    wchar_t **w = NULL, **we = NULL;
    CHECK(!get(&n, &a, &e, 0, &mode));
    CHECK(n == *count && a == *args && e == *vars && !a[n]);
    get_env(&e);
    CHECK(e == *vars);
    get_wenv(&we);
    CHECK(we == *wvars);
    char **snapshot = *initial;
    CHECK(!set_env("CRT_STARTUP_TEST=changed"));
    CHECK(*initial == snapshot && *vars != snapshot);
    CHECK(!wget(&n, &w, &we, 0, NULL));
    CHECK(n == *count && w == *wargs && we == *wvars && !w[n]);
    CHECK(!set_wenv(L"CRT_STARTUP_TEST=wide"));
    get_wenv(&we);
    CHECK(we == *wvars);
    int seen = 0;
    for (unsigned i = 0; we[i]; ++i)
        if (!wcscmp(we[i], L"CRT_STARTUP_TEST=wide"))
            ++seen;
    CHECK(seen == 1);
    CHECK(!set_env("CRT_STARTUP_TEST="));

    // MSVCR120 receives the new mode through the fifth Win64 argument.
    HMODULE vc = LoadLibraryW(L"msvcr120.dll");
    CHECK(vc);
    QueryMode query = (void *)GetProcAddress(vc, "?_query_new_mode@@YAHXZ");
    SetMode set = (void *)GetProcAddress(vc, "?_set_new_mode@@YAHH@Z");
    get = (void *)GetProcAddress(vc, "__getmainargs");
    CHECK(query && set && get);
    int saved = query();
    mode = !saved;
    uint64_t frame[4] = {UINT64_MAX, UINT64_MAX, UINT64_MAX, UINT64_MAX};
    BYTE *p = (BYTE *)frame;
    memcpy(p + 27, &mode, sizeof(mode));
    CHECK(!get((int *)(p + 1), (char ***)(p + 7), (char ***)(p + 17), 0, (int *)(p + 27)));
    CHECK(query() == mode && set(saved) == mode);
    memcpy(&n, p + 1, sizeof(n));
    memcpy(&a, p + 7, sizeof(a));
    memcpy(&e, p + 17, sizeof(e));
    CHECK(n > 0 && a && a[0] && !a[n] && e);
    CHECK(p[0] == 255 && p[5] == 255 && p[6] == 255 && p[15] == 255 && p[16] == 255);
    CHECK(p[25] == 255 && p[26] == 255 && p[31] == 255);
    CHECK(FreeLibrary(vc) && FreeLibrary(crt));
    puts("PASS legacy_startup");
    return 0;
}
