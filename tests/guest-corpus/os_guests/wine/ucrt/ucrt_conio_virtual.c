// Run in a fresh noninteractive guest process with stdin from /dev/null.
// Inject all input, direct output to an inactive virtual screen, and never
// enter character mode on an inherited host terminal.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(dll, type, name, ...)                                           \
    type(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(dll, #name); \
    CHECK(p##name != NULL)

static INPUT_RECORD key(WCHAR c) {
    INPUT_RECORD record = {0};
    record.EventType = KEY_EVENT;
    record.Event.KeyEvent.bKeyDown = TRUE;
    record.Event.KeyEvent.wRepeatCount = 1;
    record.Event.KeyEvent.uChar.UnicodeChar = c;
    return record;
}

int main(void) {
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    HMODULE crt = LoadLibraryW(L"ucrtbase.dll");
    CHECK(kernel && crt);
    BIND(kernel, BOOL, AllocConsole, void);
    BIND(kernel, BOOL, FreeConsole, void);
    BIND(kernel, BOOL, GetConsoleMode, HANDLE, DWORD *);
    BIND(kernel, BOOL, SetConsoleMode, HANDLE, DWORD);
    BIND(kernel, BOOL, SetConsoleCP, UINT);
    BIND(kernel, BOOL, SetConsoleOutputCP, UINT);
    BIND(kernel, BOOL, GetNumberOfConsoleInputEvents, HANDLE, DWORD *);
    BIND(kernel, BOOL, WriteConsoleInputW, HANDLE, const INPUT_RECORD *, DWORD, DWORD *);
    BIND(kernel, BOOL, ReadConsoleOutputCharacterW, HANDLE, WCHAR *, DWORD, COORD, DWORD *);
    BIND(kernel, BOOL, ReadConsoleOutputAttribute, HANDLE, WORD *, DWORD, COORD, DWORD *);
    BIND(kernel, HANDLE, CreateConsoleScreenBuffer, DWORD, DWORD, LPSECURITY_ATTRIBUTES, DWORD, LPVOID);
    BIND(crt, int, _kbhit, void);
    BIND(crt, int, _getch, void);
    BIND(crt, int, _getche_nolock, void);
    BIND(crt, WCHAR, _getwch, void);
    BIND(crt, WCHAR, _getwche, void);
    BIND(crt, WCHAR, _putwch, WCHAR);
    BIND(crt, int, _cputws, const WCHAR *);
    BIND(crt, int, _cgets_s, char *, size_t, size_t *);
    BIND(crt, int, _cgetws_s, WCHAR *, size_t, size_t *);

    DWORD mode = 0, n = 0;
    CHECK(!pGetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), &mode));
    CHECK(pAllocConsole());
    HANDLE input = GetStdHandle(STD_INPUT_HANDLE);
    HANDLE old_output = GetStdHandle(STD_OUTPUT_HANDLE);
    HANDLE output =
        pCreateConsoleScreenBuffer(GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
                                   CONSOLE_TEXTMODE_BUFFER, NULL);
    CHECK(output != INVALID_HANDLE_VALUE);
    CHECK(SetStdHandle(STD_OUTPUT_HANDLE, output));
    CHECK(pSetConsoleMode(input, 0) && pSetConsoleCP(1252) && pSetConsoleOutputCP(1252));

    INPUT_RECORD records[] = {key('a'), key(0), key(0x20ac), key(0), key(0x03b2)};
    records[0].Event.KeyEvent.bKeyDown = FALSE;
    records[1].EventType = MOUSE_EVENT;
    records[2].Event.KeyEvent.wRepeatCount = 2;
    records[3].Event.KeyEvent.wVirtualScanCode = 0x4b;
    records[3].Event.KeyEvent.dwControlKeyState = ENHANCED_KEY | LEFT_CTRL_PRESSED;
    CHECK(pWriteConsoleInputW(input, records, 5, &n) && n == 5);
    CHECK(p_kbhit() && p_kbhit());
    CHECK(pGetNumberOfConsoleInputEvents(input, &n) && n == 5);
    CHECK(p_getche_nolock() == 0x80);
    CHECK(pGetNumberOfConsoleInputEvents(input, &n) && n == 3);
    CHECK(p_getwch() == 0x20ac);
    CHECK(p_getch() == 0xe0 && p_kbhit() && p_getch() == 0x73);
    CHECK(p_getwche() == 0x03b2);
    CHECK(p_putwch(0x65e5) == 0x65e5);
    const WCHAR pair[] = {0xd83d, 0xde00, 0};
    CHECK(p_cputws(pair) == 0);

    WCHAR screen[7] = {0, 0, 0, 0, 0, 0, 0xaaaa};
    WORD attrs[7] = {0};
    COORD zero = {0, 0};
    CHECK(pReadConsoleOutputAttribute(output, attrs, 7, zero, &n) && n == 7);
    for (unsigned i = 0; i < 7; ++i)
        CHECK((attrs[i] & 0x0300) == (i == 2 ? 0x0100 : i == 3 ? 0x0200 : 0));
    CHECK(pReadConsoleOutputCharacterW(output, screen, 7, zero, &n) && n == 6);
    CHECK(screen[6] == 0xaaaa);
    CHECK(screen[0] == 0x20ac && screen[1] == 0x03b2 && screen[2] == 0x65e5);
    CHECK(screen[3] == 0xd83d && screen[4] == 0xde00 && screen[5] == L' ');

    INPUT_RECORD lines[] = {key('a'), key(8), key(0x20ac), key(13), key(0x03b2), key(13)};
    CHECK(pWriteConsoleInputW(input, lines, 6, &n) && n == 6);
    char bytes[4] = {'x', 'x', 'x', 'x'};
    size_t count = 42;
    CHECK(!p_cgets_s(bytes, 3, &count));
    CHECK(count == 1 && (unsigned char)bytes[0] == 0x80 && !bytes[1] && bytes[3] == 'x');
    WCHAR text[5] = {0, 0, 0, 0, 0xaaaa};
    CHECK(!p_cgetws_s(text, 4, &count));
    CHECK(count == 1 && text[0] == 0x03b2 && !text[1] && text[4] == 0xaaaa);
    CHECK(pGetConsoleMode(input, &mode) && mode == 0);

    INPUT_RECORD utf8[] = {key(0xd83d), key(0xde00)};
    CHECK(pSetConsoleCP(65001));
    CHECK(pWriteConsoleInputW(input, utf8, 2, &n) && n == 2);
    CHECK(p_getch() == 0xf0 && p_kbhit() && p_getch() == 0x9f);
    CHECK(p_getch() == 0x98 && p_getch() == 0x80);
    CHECK(pGetNumberOfConsoleInputEvents(input, &n) && !n);

    CHECK(SetStdHandle(STD_OUTPUT_HANDLE, old_output));
    CHECK(CloseHandle(output) && pFreeConsole());
    puts("PASS ucrt_conio_virtual");
    return 0;
}
