// A fresh process console and an inactive screen. No native terminal control.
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
    BIND(DWORD, GetConsoleProcessList, DWORD *, DWORD);
    BIND(BOOL, SetConsoleTitleW, LPCWSTR);
    BIND(DWORD, GetConsoleTitleW, LPWSTR, DWORD);
    BIND(HANDLE, CreateConsoleScreenBuffer, DWORD, DWORD, LPSECURITY_ATTRIBUTES, DWORD, LPVOID);
    BIND(BOOL, VerifyConsoleIoHandle, HANDLE);
    BIND(HANDLE, DuplicateConsoleHandle, HANDLE, DWORD, BOOL, DWORD);
    BIND(BOOL, CloseConsoleHandle, HANDLE);
    BIND(BOOL, SetConsoleCursorPosition, HANDLE, COORD);
    BIND(BOOL, WriteConsoleOutputCharacterW, HANDLE, LPCWSTR, DWORD, COORD, DWORD *);
    BIND(BOOL, FillConsoleOutputAttribute, HANDLE, WORD, DWORD, COORD, DWORD *);
    BIND(BOOL, ReadConsoleOutputW, HANDLE, CHAR_INFO *, COORD, COORD, SMALL_RECT *);
    BIND(BOOL, ScrollConsoleScreenBufferW, HANDLE, const SMALL_RECT *, const SMALL_RECT *, COORD,
         const CHAR_INFO *);
    BIND(HANDLE, GetConsoleInputWaitHandle, void);
    BIND(BOOL, SetConsoleInputExeNameW, LPCWSTR);
    BIND(BOOL, AddConsoleAliasW, LPWSTR, LPWSTR, LPWSTR);
    BIND(DWORD, GetConsoleAliasW, LPWSTR, LPWSTR, DWORD, LPWSTR);
    BIND(DWORD, GetConsoleAliasesLengthW, LPWSTR);
    BIND(DWORD, GetConsoleAliasesW, LPWSTR, DWORD, LPWSTR);
    BIND(BOOL, WriteConsoleInputW, HANDLE, const INPUT_RECORD *, DWORD, DWORD *);
    BIND(BOOL, ReadConsoleInputExW, HANDLE, INPUT_RECORD *, DWORD, DWORD *, USHORT);
    BIND(BOOL, ReadConsoleW, HANDLE, LPVOID, DWORD, DWORD *, LPVOID);
    BIND(DWORD, GetConsoleCommandHistoryLengthW, LPCWSTR);
    BIND(DWORD, GetConsoleCommandHistoryW, LPWSTR, DWORD, LPCWSTR);
    BIND(VOID, ExpungeConsoleCommandHistoryW, LPCWSTR);
    BIND(BOOL, FlushConsoleInputBuffer, HANDLE);

    CHECK(pAllocConsole());
    DWORD pid = 0, count = 0;
    CHECK(pGetConsoleProcessList(&pid, 1) == 1 && pid == GetCurrentProcessId());
    WCHAR text[40] = {0};
    CHECK(pSetConsoleTitleW(L"Sample"));
    CHECK(pGetConsoleTitleW(text, 3) == 6 && !wcscmp(text, L"Sa"));

    HANDLE buffer =
        pCreateConsoleScreenBuffer(GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
                                   CONSOLE_TEXTMODE_BUFFER, NULL);
    CHECK(buffer != INVALID_HANDLE_VALUE && pVerifyConsoleIoHandle(buffer));
    HANDLE copy = pDuplicateConsoleHandle(buffer, 0, FALSE, DUPLICATE_SAME_ACCESS);
    CHECK(copy != INVALID_HANDLE_VALUE);
    CHECK(pCloseConsoleHandle(buffer));
    CHECK(!pVerifyConsoleIoHandle(buffer));
    CHECK(pVerifyConsoleIoHandle(copy));
    COORD xy = {1, 1}, zero = {0, 0}, size = {4, 1};
    CHECK(pSetConsoleCursorPosition(copy, xy));
    CHECK(pWriteConsoleOutputCharacterW(copy, L"abcd", 4, xy, &count) && count == 4);
    CHECK(pFillConsoleOutputAttribute(copy, 0x2d, 4, xy, &count) && count == 4);
    SMALL_RECT source = {1, 1, 3, 1};
    CHAR_INFO fill = {0};
    fill.Char.UnicodeChar = L'_';
    fill.Attributes = 7;
    COORD shift = {2, 1};
    CHECK(pScrollConsoleScreenBufferW(copy, &source, NULL, shift, &fill));
    SMALL_RECT result = {1, 1, 9, 5};
    CHAR_INFO cells[4] = {0};
    CHECK(pReadConsoleOutputW(copy, cells, size, zero, &result));
    CHECK(result.Right == 4 && result.Bottom == 1);
    CHECK(cells[0].Char.UnicodeChar == L'_' && cells[0].Attributes == 7);
    CHECK(cells[3].Char.UnicodeChar == L'c' && cells[3].Attributes == 0x2d);
    COORD outside = {-1, 0};
    CHECK(!pSetConsoleCursorPosition(copy, outside) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pCloseConsoleHandle(copy));

    WCHAR exe[] = L"sample.exe", alias[] = L"go", target[] = L"echo $1";
    CHECK(pSetConsoleInputExeNameW(exe));
    CHECK(pAddConsoleAliasW(alias, target, exe));
    CHECK(pGetConsoleAliasW(alias, text, sizeof(text), exe) == sizeof(target));
    CHECK(!wcscmp(text, target));
    CHECK(pGetConsoleAliasesLengthW(exe) == sizeof(L"go=echo $1"));
    CHECK(pGetConsoleAliasesW(text, sizeof(text), exe) == sizeof(L"go=echo $1"));
    CHECK(!wcscmp(text, L"go=echo $1"));

    HANDLE input = GetStdHandle(STD_INPUT_HANDLE);
    CHECK(input == pGetConsoleInputWaitHandle());
    CHECK(pFlushConsoleInputBuffer(input));
    INPUT_RECORD records[6] = {0}, first = {0};
    for (int i = 0; i != 6; ++i) {
        KEY_EVENT_RECORD *key = &records[i].Event.KeyEvent;
        records[i].EventType = KEY_EVENT;
        key->bKeyDown = TRUE;
        key->wRepeatCount = 1;
        key->uChar.UnicodeChar = L"go hi\r"[i];
    }
    CHECK(pWriteConsoleInputW(input, records, 6, &count) && count == 6);
    CHECK(WaitForSingleObject(input, 0) == WAIT_OBJECT_0);
    CHECK(pReadConsoleInputExW(input, &first, 1, &count, 3) && count == 1);
    CHECK(first.Event.KeyEvent.uChar.UnicodeChar == L'g');
    CHECK(pReadConsoleW(input, text, 40, &count, NULL) && count == 9);
    CHECK(!memcmp(text, L"echo hi\r\n", count * sizeof(WCHAR)));
    CHECK(WaitForSingleObject(input, 0) == WAIT_TIMEOUT);
    CHECK(pGetConsoleCommandHistoryLengthW(exe) == sizeof(L"go hi"));
    CHECK(pGetConsoleCommandHistoryW(text, sizeof(text), exe) == sizeof(L"go hi"));
    CHECK(!wcscmp(text, L"go hi"));
    pExpungeConsoleCommandHistoryW(exe);
    CHECK(pGetConsoleCommandHistoryLengthW(exe) == 0);
    CHECK(pAddConsoleAliasW(alias, NULL, exe));
    CHECK(!pGetConsoleAliasW(alias, text, sizeof(text), exe));
    CHECK(GetLastError() == ERROR_GEN_FAILURE);

    // A valid unaligned page shares a 16 KiB host mapping with a denied
    // sibling. Read the actual bytes only after restoring its protection.
    BIND(BOOL, GetConsoleScreenBufferInfo, HANDLE, CONSOLE_SCREEN_BUFFER_INFO *);
    HANDLE screen = GetStdHandle(STD_OUTPUT_HANDLE);
    CONSOLE_SCREEN_BUFFER_INFO expected, info;
    CHECK(pGetConsoleScreenBufferInfo(screen, &expected));
    BYTE *area = VirtualAlloc(NULL, 0x4000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(area);
    memset(area, 0xa5, 0x4000);
    memcpy(area + 13, L"Term", sizeof(L"Term"));
    memcpy(area + 61, &records[3], sizeof(INPUT_RECORD));
    DWORD *copied = (DWORD *)(area + 3);
    LPWSTR title = (LPWSTR)(area + 27);
    INPUT_RECORD *record = (INPUT_RECORD *)(area + 95);
    HANDLE hidden =
        pCreateConsoleScreenBuffer(GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, NULL,
                                   CONSOLE_TEXTMODE_BUFFER, NULL);
    CHECK(hidden != INVALID_HANDLE_VALUE);
    HANDLE event = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(event);
    OVERLAPPED initial = {0}, loaded;
    initial.Internal = 0x103;
    initial.InternalHigh = 0x5555;
    initial.Offset = 0x12345678;
    initial.hEvent = event;
    memcpy(area + 201, &initial, sizeof(initial));
    memcpy(area + 249, &initial, sizeof(initial));
    DWORD *read_count = (DWORD *)(area + 341);
    DWORD *write_count = (DWORD *)(area + 349);
    DWORD *denied = (DWORD *)(area + 4094);
    OVERLAPPED *denied_ov = (OVERLAPPED *)(area + 4071);
    DWORD old;
    CHECK(VirtualProtect(area + 4096, 4096, PAGE_NOACCESS, &old));
    CHECK(pSetConsoleTitleW((LPCWSTR)(area + 13)));
    CHECK(!pSetConsoleTitleW((LPCWSTR)(area + 4095)) && GetLastError() == ERROR_NOACCESS);
    CHECK(pGetConsoleTitleW(title, 8) == 4);
    CHECK(!pGetConsoleTitleW((LPWSTR)(area + 4094), 8) && GetLastError() == ERROR_NOACCESS);
    CHECK(pGetConsoleScreenBufferInfo(screen, (CONSOLE_SCREEN_BUFFER_INFO *)(area + 161)));
    CHECK(!pGetConsoleScreenBufferInfo(screen, (CONSOLE_SCREEN_BUFFER_INFO *)(area + 4092)));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pWriteConsoleInputW(input, (const INPUT_RECORD *)(area + 4091), 1, copied));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(pWriteConsoleInputW(input, (const INPUT_RECORD *)(area + 61), 1, copied));
    CHECK(!pReadConsoleInputExW(input, (INPUT_RECORD *)(area + 4095), 1, copied, 2));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(pReadConsoleInputExW(input, record, 1, copied, 2));
    // Denied counts and completion storage must fail before consuming
    // keys, changing the screen or signaling the completion event.
    CHECK(SetConsoleMode(input, 0));
    CHECK(pWriteConsoleInputW(input, records + 3, 2, &count) && count == 2);
    CHECK(!pReadConsoleW(input, text, 1, denied, NULL) && GetLastError() == ERROR_NOACCESS);
    CHECK(!ReadFile(input, area + 361, 1, denied, NULL) && GetLastError() == ERROR_NOACCESS);
    CHECK(!ReadFile(input, area + 361, 1, read_count, denied_ov) && GetLastError() == ERROR_NOACCESS);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    CHECK(ReadFile(input, area + 361, 1, read_count, (OVERLAPPED *)(area + 201)));
    CHECK(WaitForSingleObject(event, 0) == WAIT_OBJECT_0 && ResetEvent(event));
    CHECK(pReadConsoleW(input, area + 367, 1, (DWORD *)(area + 381), NULL));
    CHECK(!WriteFile(hidden, "bad", 3, denied, NULL) && GetLastError() == ERROR_NOACCESS);
    CHECK(!WriteFile(hidden, "bad", 3, write_count, denied_ov) && GetLastError() == ERROR_NOACCESS);
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    CHECK(WriteFile(hidden, area + 361, 1, write_count, (OVERLAPPED *)(area + 249)));
    CHECK(WaitForSingleObject(event, 0) == WAIT_OBJECT_0);
    SMALL_RECT first_cell = {0, 0, 0, 0};
    COORD one = {1, 1};
    CHECK(pReadConsoleOutputW(hidden, cells, one, zero, &first_cell));
    CHECK(cells[0].Char.UnicodeChar == L'h');
    CHECK(VirtualProtect(area + 4096, 4096, PAGE_READWRITE, &old) && old == PAGE_NOACCESS);
    memcpy(&count, read_count, sizeof(count));
    CHECK(count == 1 && area[361] == 'h' && area[362] == 0xa5);
    memcpy(&count, area + 381, sizeof(count));
    CHECK(count == 1 && area[367] == 'i' && !area[368] && area[369] == 0xa5);
    memcpy(&count, write_count, sizeof(count));
    CHECK(count == 1 && area[340] == 0xa5 && area[345] == 0xa5 && area[353] == 0xa5);
    for (DWORD offset = 201; offset <= 249; offset += 48) {
        memcpy(&loaded, area + offset, sizeof(loaded));
        CHECK(loaded.Internal == 0 && loaded.InternalHigh == 1);
        CHECK(loaded.Offset == initial.Offset && loaded.hEvent == event);
        CHECK(area[offset - 1] == 0xa5 && area[offset + sizeof(loaded)] == 0xa5);
    }
    CHECK(CloseHandle(event) && pCloseConsoleHandle(hidden));
    memcpy(&count, copied, sizeof(count));
    CHECK(count == 1 && !memcmp(record, &records[3], sizeof(INPUT_RECORD)));
    CHECK(!memcmp(title, L"Term", sizeof(L"Term")) && area[26] == 0xa5 && area[37] == 0xa5);
    CHECK(area[2] == 0xa5 && area[7] == 0xa5 && area[94] == 0xa5 && area[115] == 0xa5);
    memcpy(&info, area + 161, sizeof(info));
    CHECK(!memcmp(&info, &expected, sizeof(info)));
    CHECK(area[160] == 0xa5 && area[183] == 0xa5 && area[4094] == 0xa5 && area[4095] == 0xa5);
    CHECK(VirtualFree(area, 0, MEM_RELEASE));

    CHECK(pFreeConsole());
    puts("PASS kernel32_console");
    return 0;
}
