// Win64 CRT thread data across the VC10-to-VC11 locale-cache transition.
#undef _WIN32_WINNT
#include "check.h"

typedef unsigned char *(__cdecl *ptd_fn)(void);
typedef unsigned (__cdecl *id_fn)(void);
typedef int *(__cdecl *errno_fn)(void);
typedef unsigned long *(__cdecl *dos_fn)(void);
typedef void *(__cdecl *generic_fn)(void);
typedef void (__cdecl *seed_fn)(unsigned);
typedef int (__cdecl *rand_fn)(void);
typedef int (__cdecl *mode_fn)(int);
typedef char *(__cdecl *tok_fn)(char *, const char *);
typedef wchar_t *(__cdecl *wtok_fn)(wchar_t *, const wchar_t *);
typedef char *(__cdecl *err_fn)(int);
typedef wchar_t *(__cdecl *werr_fn)(int);
typedef void *(__cdecl *fls_get_fn)(DWORD);
typedef BOOL (__cdecl *fls_set_fn)(DWORD, void *);
typedef void (__cdecl *init_fn)(unsigned char *, void *);
typedef void (__cdecl *free_fn)(void *);
#define BIND(type, name) ((type)(void *)GetProcAddress(mod, name))
#define AT(type, offset) (*(type *)(base + (offset)))
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    const wchar_t *dlls[] = {L"msvcr80.dll", L"msvcr90.dll", L"msvcr100.dll", L"msvcr110.dll", L"msvcr120.dll"};
    unsigned indices[5];
    for (int i = 0; i < 5; ++i) {
        HMODULE mod = LoadLibraryW(dlls[i]);
        CHECK(mod);
        ptd_fn get = BIND(ptd_fn, "_getptd");
        id_fn fls = BIND(id_fn, "__get_flsindex");
        id_fn tls = BIND(id_fn, "__get_tlsindex");
        errno_fn err = BIND(errno_fn, "_errno");
        dos_fn dos = BIND(dos_fn, "__doserrno");
        generic_fn fpe = BIND(generic_fn, "__fpecode");
        generic_fn xcpt = BIND(generic_fn, "__pxcptinfoptrs");
        seed_fn seed = BIND(seed_fn, "srand");
        rand_fn next = BIND(rand_fn, "rand");
        mode_fn config = BIND(mode_fn, "_configthreadlocale");
        CHECK(get && fls && tls && err && dos && fpe && xcpt && seed && next && config);
        SetLastError(0x6512);
        unsigned char *base = get();
        CHECK(base && base == get() && GetLastError() == 0x6512);
        indices[i] = fls();
        CHECK(indices[i] == tls() && indices[i] && indices[i] != FLS_OUT_OF_INDEXES);
        CHECK(FlsGetValue(indices[i]) == base);
        for (int j = 0; j < i; ++j) CHECK(indices[j] != indices[i]);
        CHECK(AT(DWORD, 0) == GetCurrentThreadId() && AT(HANDLE, 8) == INVALID_HANDLE_VALUE);
        CHECK((void *)err() == base + 0x10 && (void *)dos() == base + 0x14);
        CHECK(fpe() == base + 0xb0 && xcpt() == base + 0xa8);
        unsigned saved = AT(unsigned, 0x1c);
        seed(1234);
        CHECK(AT(unsigned, 0x1c) == 1234);
        AT(unsigned, 0x1c) = 1;
        CHECK(next() == 41);
        seed(saved);
        void *mb = AT(void *, 0xb8), *loc = AT(void *, 0xc0);
        CHECK(mb && loc && AT(int, 0xc8) == 1);
        CHECK(config(1) == 2 && AT(int, 0xc8) == 3);
        CHECK(AT(void *, 0xb8) == mb && AT(void *, 0xc0) == loc);
        CHECK(config(2) == 1 && AT(int, 0xc8) == 1);
        if (i < 3) {
            CHECK(base[0x174] == 'C' && base[0x1f7] == 'C');
            fls_get_fn read_slot = BIND(fls_get_fn, i ? "___fls_getvalue@4" : "__fls_getvalue");
            fls_set_fn write_slot = BIND(fls_set_fn, i ? "___fls_setvalue@8" : "__fls_setvalue");
            CHECK(read_slot && write_slot);
            DWORD idx = FlsAlloc(NULL);
            CHECK(idx != FLS_OUT_OF_INDEXES && write_slot(idx, &saved));
            CHECK(read_slot(idx) == &saved && FlsFree(idx));
            CHECK(!write_slot(idx, &saved) && GetLastError() == ERROR_INVALID_PARAMETER);
        } else {
            CHECK(AT(WCHAR, 0x164) == 'C' && AT(WCHAR, 0x26a) == 'C');
        }
        if (i == 1) {
            tok_fn tok = BIND(tok_fn, "strtok");
            tok_fn mtok = BIND(tok_fn, "_mbstok");
            wtok_fn wtok = BIND(wtok_fn, "wcstok");
            err_fn msg = BIND(err_fn, "strerror");
            werr_fn wmsg = BIND(werr_fn, "_wcserror");
            CHECK(tok && mtok && wtok && msg && wmsg);
            char text[] = "a,b", mtext[] = "c,d";
            wchar_t wtext[] = L"e,f";
            CHECK(tok(text, ",") == text && AT(char *, 0x20) == text + 2);
            CHECK(mtok(mtext, ",") == mtext && AT(char *, 0x30) == mtext + 2);
            CHECK(wtok(wtext, L",") == wtext && AT(wchar_t *, 0x28) == wtext + 2);
            CHECK(msg(2) == AT(char *, 0x38) && wmsg(2) == AT(wchar_t *, 0x40));
        }
        init_fn init = BIND(init_fn, "_initptd");
        free_fn release = BIND(free_fn, "_freefls");
        CHECK(init && release);
        unsigned char *copy = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, 0x478);
        CHECK(copy);
        copy[0] = 0xad;
        init(copy, NULL);
        CHECK(copy[0] == 0xad && copy[0x1c] == 1 && copy[0xc8] == 1);
        CHECK(copy[i < 3 ? 0x174 : 0x164] == 'C');
        release(copy);
        release(NULL);
    }
    puts("PASS crt_ptd");
    return 0;
}
