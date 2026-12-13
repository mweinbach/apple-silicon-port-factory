// Guest-only logical screen metrics and keyboard records. No terminal control.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(result, name, ...)                                                   \
    result(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(kernel, #name); \
    CHECK(p##name)

int main(void) {
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    CHECK(kernel);
    BIND(BOOL, AllocConsole, void);
    BIND(BOOL, FreeConsole, void);
    BIND(HANDLE, CreateConsoleScreenBuffer, DWORD, DWORD, LPSECURITY_ATTRIBUTES, DWORD, LPVOID);
    BIND(BOOL, SetConsoleActiveScreenBuffer, HANDLE);
    BIND(BOOL, GetConsoleScreenBufferInfo, HANDLE, CONSOLE_SCREEN_BUFFER_INFO *);
    BIND(BOOL, SetConsoleScreenBufferSize, HANDLE, COORD);
    BIND(BOOL, SetConsoleWindowInfo, HANDLE, BOOL, const SMALL_RECT *);
    BIND(BOOL, GetConsoleMode, HANDLE, DWORD *);
    BIND(BOOL, SetConsoleMode, HANDLE, DWORD);
    BIND(BOOL, GetCurrentConsoleFont, HANDLE, BOOL, CONSOLE_FONT_INFO *);
    BIND(BOOL, GetCurrentConsoleFontEx, HANDLE, BOOL, CONSOLE_FONT_INFOEX *);
    BIND(DWORD, GetNumberOfConsoleFonts, void);
    BIND(COORD, GetConsoleFontSize, HANDLE, DWORD);
    BIND(DWORD, GetConsoleFontInfo, HANDLE, BOOL, DWORD, CONSOLE_FONT_INFO *);
    BIND(BOOL, SetConsoleFont, HANDLE, DWORD);
    BIND(BOOL, SetCurrentConsoleFontEx, HANDLE, BOOL, CONSOLE_FONT_INFOEX *);
    BIND(COORD, GetLargestConsoleWindowSize, HANDLE);
    BIND(BOOL, GetConsoleCharType, HANDLE, COORD, DWORD *);
    BIND(BOOL, WriteConsoleOutputAttribute, HANDLE, const WORD *, DWORD, COORD, DWORD *);
    BIND(BOOL, WriteConsoleInputVDMA, HANDLE, const INPUT_RECORD *, DWORD, DWORD *);
    BIND(BOOL, WriteConsoleInputVDMW, HANDLE, const INPUT_RECORD *, DWORD, DWORD *);
    BIND(BOOL, SetConsoleCommandHistoryMode, DWORD);
    BIND(BOOL, WriteConsoleInputW, HANDLE, const INPUT_RECORD *, DWORD, DWORD *);
    BIND(BOOL, ReadConsoleInputExW, HANDLE, INPUT_RECORD *, DWORD, DWORD *, USHORT);
    BIND(BOOL, ReadConsoleA, HANDLE, LPVOID, DWORD, DWORD *, LPVOID);
    BIND(BOOL, ReadConsoleW, HANDLE, LPVOID, DWORD, DWORD *, LPVOID);
    BIND(BOOL, VerifyConsoleIoHandle, HANDLE);

    CHECK(pAllocConsole());
    CHECK(CreateFileW(L"CON", GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
                      OPEN_EXISTING, 0, NULL) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    HANDLE input = GetStdHandle(STD_INPUT_HANDLE);
    HANDLE screen =
        pCreateConsoleScreenBuffer(GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
                                   CONSOLE_TEXTMODE_BUFFER, NULL);
    CHECK(screen != INVALID_HANDLE_VALUE);

    // The new screen is still inactive. No VT bytes reach host stdio.
    BIND(HANDLE, DuplicateConsoleHandle, HANDLE, DWORD, BOOL, DWORD);
    BIND(BOOL, WriteConsoleA, HANDLE, const VOID *, DWORD, LPDWORD, LPVOID);
    BIND(BOOL, ReadConsoleOutputW, HANDLE, CHAR_INFO *, COORD, COORD, SMALL_RECT *);
    HMODULE base = GetModuleHandleW(L"kernelbase.dll");
    CHECK(base);
    BOOL(WINAPI * same)(HANDLE, HANDLE) = (void *)GetProcAddress(base, "CompareObjectHandles");
    CHECK(same);
    HANDLE reader = pDuplicateConsoleHandle(screen, GENERIC_READ, FALSE, 0);
    HANDLE writer = pDuplicateConsoleHandle(screen, GENERIC_WRITE, FALSE, 0);
    CHECK(reader != INVALID_HANDLE_VALUE && writer != INVALID_HANDLE_VALUE);
    CHECK(same(screen, reader) && same(reader, writer));
    CHECK(!same(screen, GetStdHandle(STD_OUTPUT_HANDLE)));
    CHECK(pDuplicateConsoleHandle(reader, GENERIC_WRITE, FALSE, 0) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    DWORD done = 7;
    CHECK(!pWriteConsoleA(reader, "x", 1, &done, NULL) && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(!done);
    CHECK(pSetConsoleMode(screen, 7));
    const char first_vt[] = "\x1b[2;";
    const char second_vt[] = "3H\x1b[31;104mV\x1b[0m\x1b[H";
    CHECK(pWriteConsoleA(screen, first_vt, sizeof(first_vt) - 1, &done, NULL) &&
          done == sizeof(first_vt) - 1);
    CHECK(pWriteConsoleA(writer, second_vt, sizeof(second_vt) - 1, &done, NULL) &&
          done == sizeof(second_vt) - 1);
    SMALL_RECT one_cell = {2, 1, 2, 1};
    COORD one = {1, 1}, zero = {0, 0};
    CHAR_INFO vt_cell;
    CHECK(!pReadConsoleOutputW(writer, &vt_cell, one, zero, &one_cell) &&
          GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pReadConsoleOutputW(reader, &vt_cell, one, zero, &one_cell));
    CHECK(vt_cell.Char.UnicodeChar == L'V' && vt_cell.Attributes == 0x94);
    DWORD priority = 1;
    CHECK(SetFileInformationByHandle(screen, FileIoPriorityHintInfo, &priority, sizeof(priority)));
    priority = 42;
    CHECK(GetFileInformationByHandleEx(reader, FileIoPriorityHintInfo, &priority, sizeof(priority)));
    CHECK(priority == 1);
    CHECK(CloseHandle(writer) && CloseHandle(reader));
    CHECK(pSetConsoleMode(screen, 3));

    CONSOLE_FONT_INFOEX font = {0};
    CHECK(!pGetCurrentConsoleFontEx(input, FALSE, &font) && GetLastError() == ERROR_INVALID_PARAMETER);
    font.cbSize = sizeof(font);
    CHECK(!pGetCurrentConsoleFontEx(input, FALSE, &font) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(pGetCurrentConsoleFontEx(screen, FALSE, &font));
    CHECK(font.nFont < pGetNumberOfConsoleFonts() && font.FaceName[0] != 0 && font.FontWeight > 0);
    COORD cell = pGetConsoleFontSize(screen, font.nFont);
    CHECK(cell.X > 0 && cell.Y > 0 && cell.X == font.dwFontSize.X && cell.Y == font.dwFontSize.Y);
    CONSOLE_FONT_INFO current;
    CHECK(pGetCurrentConsoleFont(screen, FALSE, &current));
    CHECK(current.nFont == font.nFont && current.dwFontSize.X == cell.X && current.dwFontSize.Y == cell.Y);
    cell = pGetConsoleFontSize(screen, pGetNumberOfConsoleFonts());
    CHECK(!cell.X && !cell.Y && GetLastError() == ERROR_INVALID_PARAMETER);

    CONSOLE_FONT_INFO fonts[2];
    CHECK(pGetConsoleFontInfo(screen, FALSE, 2, fonts) == 2);
    CHECK(fonts[0].nFont == 0 && fonts[1].nFont == 1);
    COORD largest = pGetLargestConsoleWindowSize(screen);
    CHECK(!pSetConsoleFont(screen, pGetNumberOfConsoleFonts()) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pSetConsoleFont(screen, 1));
    CHECK(pGetCurrentConsoleFont(screen, FALSE, &current) && current.nFont == 1);
    CHECK(current.dwFontSize.Y != font.dwFontSize.Y);
    COORD smaller = pGetLargestConsoleWindowSize(screen);
    CHECK(smaller.X > largest.X && smaller.Y > largest.Y);
    CHECK(pSetCurrentConsoleFontEx(screen, FALSE, &font));
    CHECK(pGetCurrentConsoleFont(screen, FALSE, &current) && current.nFont == font.nFont);

    SMALL_RECT viewport = {0, 0, 11, 4};
    CHECK(pSetConsoleWindowInfo(screen, TRUE, &viewport));
    CHECK(pGetConsoleFontInfo(screen, FALSE, 1, &current));
    CHECK(current.dwFontSize.X == 12 && current.dwFontSize.Y == 5);
    CHECK(pSetConsoleActiveScreenBuffer(screen));
    DWORD mode = 0, count = 0;
    CHECK(pGetConsoleMode(input, &mode));
    CHECK(pSetConsoleMode(input, mode | ENABLE_WINDOW_INPUT));
    COORD resize = {35, 8};
    CHECK(pSetConsoleScreenBufferSize(screen, resize));
    CONSOLE_SCREEN_BUFFER_INFO info;
    CHECK(pGetConsoleScreenBufferInfo(screen, &info));
    CHECK(pGetCurrentConsoleFont(screen, TRUE, &current));
    CHECK(current.dwFontSize.X == info.dwMaximumWindowSize.X &&
          current.dwFontSize.Y == info.dwMaximumWindowSize.Y);
    INPUT_RECORD event;
    CHECK(pReadConsoleInputExW(input, &event, 1, &count, 2) && count == 1);
    CHECK(event.EventType == WINDOW_BUFFER_SIZE_EVENT);
    CHECK(event.Event.WindowBufferSizeEvent.dwSize.X == 35 &&
          event.Event.WindowBufferSizeEvent.dwSize.Y == 8);

    WORD attrs[2] = {COMMON_LVB_LEADING_BYTE | 7, COMMON_LVB_TRAILING_BYTE | 7};
    COORD left = {1, 1}, right = {2, 1};
    CHECK(pWriteConsoleOutputAttribute(screen, attrs, 2, left, &count) && count == 2);
    DWORD type = 0;
    CHECK(pGetConsoleCharType(screen, left, &type) && type == 2);
    CHECK(pGetConsoleCharType(screen, right, &type) && type == 3);

    INPUT_RECORD keys[5] = {0};
    for (int i = 0; i < 5; ++i) {
        keys[i].EventType = KEY_EVENT;
        KEY_EVENT_RECORD *key = &keys[i].Event.KeyEvent;
        key->bKeyDown = TRUE;
        key->wRepeatCount = 1;
        key->uChar.UnicodeChar = L"ab\0X\r"[i];
    }
    keys[2].Event.KeyEvent.wVirtualKeyCode = VK_HOME;
    WCHAR line[16] = {0};
    CHECK(!pSetConsoleCommandHistoryMode(55) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pSetConsoleCommandHistoryMode(0));
    CHECK(pWriteConsoleInputW(input, keys, 5, &count) && count == 5);
    CHAR first = 0;
    CHECK(pReadConsoleA(input, &first, 1, &count, NULL) && count == 1 && first == 'X');
    CHECK(pReadConsoleW(input, line, 16, &count, NULL) && count == 4);
    CHECK(!memcmp(line, L"ab\r\n", count * sizeof(WCHAR)));
    CHECK(pSetConsoleCommandHistoryMode(1));
    CHECK(pWriteConsoleInputW(input, keys, 5, &count) && count == 5);
    CHECK(pReadConsoleW(input, line, 16, &count, NULL) && count == 4);
    CHECK(!memcmp(line, L"Xb\r\n", count * sizeof(WCHAR)));

    INPUT_RECORD order[4];
    CHECK(pWriteConsoleInputW(input, &keys[3], 1, &count) && count == 1);
    CHECK(pWriteConsoleInputVDMW(input, &keys[0], 2, &count) && count == 2);
    CHECK(pWriteConsoleInputVDMA(input, &keys[4], 1, &count) && count == 1);
    CHECK(pReadConsoleInputExW(input, order, 4, &count, 2) && count == 4);
    CHECK(order[0].Event.KeyEvent.uChar.UnicodeChar == 13);
    CHECK(order[1].Event.KeyEvent.uChar.UnicodeChar == 'a');
    CHECK(order[2].Event.KeyEvent.uChar.UnicodeChar == 'b');
    CHECK(order[3].Event.KeyEvent.uChar.UnicodeChar == 'X');

    CHECK(pFreeConsole());
    CHECK(!pVerifyConsoleIoHandle(screen));
    CHECK(CloseHandle(screen));
    puts("PASS kernel32_console_state");
    return 0;
}
