// Exercise Win64 register narrowing and actual UCRT console I/O without an
// interactive terminal. This runtime uses the active standard handles.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(type, symbol, ...)                                                   \
    type(__cdecl *p##symbol)(__VA_ARGS__) = (void *)GetProcAddress(crt, #symbol); \
    CHECK(p##symbol != NULL)

// The upper half of ECX need not be clean when a Windows caller passes WCHAR.
__attribute__((naked)) static WCHAR dirty_wchar(void *entry, unsigned bits) {
    __asm__("movq %rcx, %rax\n\t"
            "movl %edx, %ecx\n\t"
            "jmp *%rax");
}

int main(void) {
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(crt);
    BIND(int, _getch, void);
    BIND(int, _getch_nolock, void);
    BIND(int, _getche_nolock, void);
    BIND(int, _ungetch, int);
    BIND(int, _ungetch_nolock, int);
    BIND(int, _kbhit, void);
    BIND(WCHAR, _getwch, void);
    BIND(WCHAR, _getwche, void);
    BIND(WCHAR, _ungetwch, WCHAR);
    BIND(WCHAR, _ungetwch_nolock, WCHAR);
    BIND(int, _putch_nolock, int);
    BIND(WCHAR, _putwch, WCHAR);
    BIND(int, _cputws, const WCHAR *);
    BIND(char *, _cgets, char *);
    BIND(int, _cgets_s, char *, size_t, size_t *);
    BIND(int, _cgetws_s, WCHAR *, size_t, size_t *);

    HANDLE in, src, dst, out;
    HANDLE saved_in = GetStdHandle(STD_INPUT_HANDLE);
    HANDLE saved_out = GetStdHandle(STD_OUTPUT_HANDLE);
    CHECK(CreatePipe(&in, &src, NULL, 0) && CreatePipe(&dst, &out, NULL, 0));
    CHECK(SetStdHandle(STD_INPUT_HANDLE, in));
    CHECK(SetStdHandle(STD_OUTPUT_HANDLE, out));
    CHECK(p_kbhit() == 0);
    CHECK(p_ungetch(EOF) == EOF);
    CHECK(p_ungetch_nolock(0x41) == 0x41 && p_kbhit());
    CHECK(p_ungetch(0x42) == EOF);
    CHECK(dirty_wchar((void *)p_ungetwch, 0xababffff) == 0xffff);
    CHECK(dirty_wchar((void *)p_ungetwch, 0xabab03b2) == 0x03b2);
    CHECK(p_ungetwch_nolock(65) == 0xffff);
    CHECK(p_getwch() == 0x03b2 && p_getch() == 0x41 && !p_kbhit());

    static const unsigned char input[] = "A\xce\xb2x\r\n\xe2\x82\xac\nZ\n";
    DWORD n = 0;
    CHECK(WriteFile(src, input, sizeof(input) - 1, &n, NULL) && n == sizeof(input) - 1);
    CHECK(CloseHandle(src));
    CHECK(p_getche_nolock() == 'A');
    CHECK(p_getwche() == 0x03b2);
    char b[] = {3, 0x55, 0x55, 0x55, 0x55, 0x55};
    CHECK(p_cgets(b) == b + 2 && b[1] == 1 && b[2] == 'x' && !b[3] && b[4] == 0x55);
    _Alignas(8) unsigned char wide[10], count[10];
    memset(wide, 0xcc, sizeof(wide));
    memset(count, 0xcc, sizeof(count));
    WCHAR *w = (WCHAR *)(wide + 1);
    size_t *got = (size_t *)(count + 1);
    size_t units = 0;
    CHECK(p_cgetws_s(w, 3, got) == 0);
    memcpy(&units, count + 1, sizeof(units));
    CHECK(units == 1 && count[0] == 0xcc && count[9] == 0xcc);
    CHECK(wide[0] == 0xcc && wide[1] == 0xac && wide[2] == 0x20);
    CHECK(!wide[3] && !wide[4] && wide[5] == 0xcc);
    CHECK(p_cgets_s(b, 3, got) == 0 && b[0] == 'Z' && b[1] == 0);
    CHECK(p_getch_nolock() == EOF);
    CHECK(p_putch_nolock(0) == 0);
    CHECK(dirty_wchar((void *)p_putwch, 0x888800e9) == 0xe9);
    CHECK(p_cputws(w) == 0);
    CHECK(SetStdHandle(STD_INPUT_HANDLE, saved_in));
    CHECK(SetStdHandle(STD_OUTPUT_HANDLE, saved_out));
    CHECK(CloseHandle(in) && CloseHandle(out));
    static const unsigned char expect[] = "A\xce\xb2\0\xc3\xa9\xe2\x82\xac";
    unsigned char result[32] = {0};
    CHECK(ReadFile(dst, result, sizeof(result), &n, NULL));
    CHECK(n == sizeof(expect) - 1 && !memcmp(result, expect, n));
    CHECK(CloseHandle(dst));
    puts("conio ok");
    puts("PASS ucrt_conio");
    return 0;
}
