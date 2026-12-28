// Standalone x86-64 guest. Only disposable SZDD and file-log fixtures are written.
#undef _WIN32_WINNT
#include "check.h"

#define LOAD(name, result, ...)                                             \
    result(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(dll, #name); \
    CHECK(name != NULL)

static int table_checks(HMODULE dll) {
    LOAD(StringTableInitializeEx, HANDLE, DWORD, DWORD);
    LOAD(StringTableDestroy, void, HANDLE);
    LOAD(StringTableAddStringEx, DWORD, HANDLE, LPCWSTR, DWORD, const void *, DWORD);
    LOAD(pSetupStringTableLookUpStringEx, DWORD, HANDLE, LPCWSTR, DWORD, void *, DWORD);
    LOAD(StringTableStringFromIdEx, BOOL, HANDLE, DWORD, LPWSTR, DWORD *);
    CHECK((void *)StringTableAddStringEx == (void *)GetProcAddress(dll, "pSetupStringTableAddStringEx"));
    HANDLE table = StringTableInitializeEx(4, 0);
    CHECK(table);
    DWORD payload = 0x7233dda1, out = 0xffffffff;
    DWORD id = StringTableAddStringEx(table, L"FiLe", 0, &payload, 4);
    CHECK(id == 509 * sizeof(DWORD));
    CHECK(pSetupStringTableLookUpStringEx(table, L"FILE", 0, &out, 2) == id);
    CHECK(out == 0xffffdda1);
    WCHAR wide[6] = {0x1357};
    DWORD length = 8;
    CHECK(!StringTableStringFromIdEx(table, id, wide, &length));
    CHECK(length == 10 && wide[0] == 0x1357);
    CHECK(StringTableStringFromIdEx(table, id, wide, &length));
    CHECK(!wcscmp(wide, L"file"));
    StringTableDestroy(table);
    return 0;
}

static int disk_checks(HMODULE dll) {
    LOAD(SetupCreateDiskSpaceListA, HANDLE, void *, DWORD, UINT);
    LOAD(SetupAddToDiskSpaceListW, BOOL, HANDLE, LPCWSTR, LONGLONG, UINT, void *, UINT);
    LOAD(SetupQuerySpaceRequiredOnDriveA, BOOL, HANDLE, LPCSTR, LONGLONG *, void *, UINT);
    LOAD(SetupQueryDrivesInDiskSpaceListW, BOOL, HANDLE, LPWSTR, DWORD, DWORD *);
    LOAD(SetupDestroyDiskSpaceList, BOOL, HANDLE);
    HANDLE disk = SetupCreateDiskSpaceListA(NULL, 0, 1);
    CHECK(disk);
    CHECK(SetupAddToDiskSpaceListW(disk, L"R:/pkg", 0x100000001LL, 0, NULL, 0));
    CHECK(SetupAddToDiskSpaceListW(disk, L"c:/test", 0, 2, NULL, 0));
    LONGLONG size = -1;
    CHECK(SetupQuerySpaceRequiredOnDriveA(disk, "r:", &size, NULL, 0));
    CHECK(size == 0x100001000LL);
    CHECK(!SetupQuerySpaceRequiredOnDriveA(disk, "u:", &size, NULL, 0));
    CHECK(GetLastError() == ERROR_INVALID_DRIVE && size == 0x100001000LL);
    WCHAR drives[7];
    DWORD count = 0;
    CHECK(SetupQueryDrivesInDiskSpaceListW(disk, drives, 7, &count));
    CHECK(count == 7 && !memcmp(drives, L"c:\0r:\0", sizeof(drives)));
    CHECK(SetupDestroyDiskSpaceList(disk));
    CHECK(!SetupDestroyDiskSpaceList(disk) && GetLastError() == ERROR_INVALID_HANDLE);
    return 0;
}

typedef struct {
    HANDLE queue;
    BOOL(WINAPI *count)(HANDLE, UINT, UINT *);
    unsigned seen;
} ScanState;

static UINT CALLBACK inspect(void *arg, UINT event, UINT_PTR p1, UINT_PTR p2) {
    ScanState *state = arg;
    UINT n = 0;
    if (event != 0x0f || p2 || !p1 || strcmp((const char *)p1, "R:\\dst\\new.bin"))
        return 40;
    if (!state->count(state->queue, 0, &n) || n != 1)
        return 41;
    ++state->seen;
    return 123;
}

static UINT CALLBACK decline_copy(void *arg, UINT event, UINT_PTR p1, UINT_PTR p2) {
    unsigned *seen = arg;
    if (event == 1) {
        if (p1 != 0x100001234ULL || p2 != 0)
            return 0;
        *seen |= 1;
    } else if (event == 3) {
        if (p1 != 0 || p2 != 1)
            return 0;
        *seen |= 2;
    } else if (event == 14) {
        const WCHAR *const *media = (const WCHAR *const *)p1;
        if (wcscmp(media[3], L"M:\\src") || wcscmp(media[4], L"old.bin"))
            return 0;
        *seen |= 4;
    } else if (event == 11) {
        const WCHAR *const *paths = (const WCHAR *const *)p1;
        if (wcscmp(paths[0], L"R:\\dst\\new.bin") || wcscmp(paths[1], L"M:\\src\\old.bin"))
            return 0;
        *seen |= 8;
        return 2; /* FILEOP_SKIP */
    } else if (event == 4) {
        *seen |= 16;
    } else if (event == 2 && p1 == 1) {
        *seen |= 32;
    } else {
        *seen |= 64;
        return 0;
    }
    return 1;
}

static int queue_checks(HMODULE dll) {
    LOAD(SetupOpenFileQueue, HANDLE, void);
    LOAD(SetupCloseFileQueue, BOOL, HANDLE);
    LOAD(SetupGetFileQueueCount, BOOL, HANDLE, UINT, UINT *);
    LOAD(SetupQueueCopyA, BOOL, HANDLE, LPCSTR, LPCSTR, LPCSTR, LPCSTR, LPCSTR, LPCSTR, LPCSTR, DWORD);
    typedef UINT(CALLBACK * FileCallback)(void *, UINT, UINT_PTR, UINT_PTR);
    LOAD(SetupScanFileQueueA, BOOL, HANDLE, DWORD, HWND, FileCallback, void *, DWORD *);
    LOAD(SetupCommitFileQueueW, BOOL, HWND, HANDLE, FileCallback, void *);
    CHECK((void *)SetupCommitFileQueueW == (void *)GetProcAddress(dll, "SetupCommitFileQueue"));
    HANDLE queue = SetupOpenFileQueue();
    CHECK(queue && queue != INVALID_HANDLE_VALUE);
    CHECK(SetupQueueCopyA(queue, "M:", "src", "old.bin", NULL, NULL, "R:\\dst", "new.bin", 0x42));
    ScanState state = {queue, SetupGetFileQueueCount, 0};
    DWORD result = 0;
    CHECK(!SetupScanFileQueueA(queue, 4, NULL, inspect, &state, &result));
    CHECK(state.seen == 1 && result == 123);
    unsigned messages = 0;
    CHECK(SetupCommitFileQueueW((HWND)0x100001234ULL, queue, decline_copy, &messages));
    CHECK(messages == 63);
    CHECK(SetupCloseFileQueue(queue));
    return 0;
}

static int temporary_sources(HMODULE dll) {
    LOAD(SetupSetSourceListW, BOOL, DWORD, LPCWSTR *, UINT);
    LOAD(SetupAddToSourceListA, BOOL, DWORD, LPCSTR);
    LOAD(SetupQuerySourceListW, BOOL, DWORD, LPCWSTR **, UINT *);
    LOAD(SetupFreeSourceListW, BOOL, LPCWSTR **, UINT);
    LOAD(SetupCancelTemporarySourceList, BOOL, void);
    LPCWSTR initial[] = {L"R:\\one", L"F:\\x86"};
    CHECK(SetupSetSourceListW(1, initial, 2));
    CHECK(SetupAddToSourceListA(0x10, "f:\\x86"));
    LPCWSTR *snapshot = NULL;
    UINT count = 0;
    CHECK(SetupQuerySourceListW(0, &snapshot, &count));
    CHECK(snapshot && count == 2);
    CHECK(!wcscmp(snapshot[0], L"f:") && !wcscmp(snapshot[1], L"R:\\one"));
    CHECK(SetupCancelTemporarySourceList());
    CHECK(!wcscmp(snapshot[1], L"R:\\one"));
    CHECK(!SetupFreeSourceListW(&snapshot, 1));
    CHECK(SetupFreeSourceListW(&snapshot, count) && !snapshot);
    return 0;
}

static int context_checks(HMODULE dll) {
    LOAD(SetupInitDefaultQueueCallbackEx, void *, HWND, HWND, UINT, DWORD, void *);
    LOAD(SetupDefaultQueueCallbackW, UINT, void *, UINT, UINT_PTR, UINT_PTR);
    LOAD(SetupTermDefaultQueueCallback, void, void *);
    void *context = SetupInitDefaultQueueCallbackEx(NULL, INVALID_HANDLE_VALUE, 0, 0, NULL);
    CHECK(context && *(DWORD *)context == 0x43515053);
    CHECK(SetupDefaultQueueCallbackW(context, 1, 0, 0) == 1);
    struct {
        LPCWSTR reserved, tag, description, directory, filename;
        DWORD flags;
    } media = {NULL, NULL, NULL, L"M:\\src", L"payload.bin", 0};
    WCHAR path[MAX_PATH];
    CHECK(SetupDefaultQueueCallbackW(context, 14, (UINT_PTR)&media, (UINT_PTR)path) == 1);
    CHECK(!wcscmp(path, media.directory));
    CHECK(SetupDefaultQueueCallbackW(context, 13, 0, 0) == 2);
    SetupTermDefaultQueueCallback(context);
    CHECK(SetupDefaultQueueCallbackW(context, 1, 0, 0) == 0);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    return 0;
}

/* A complete mode A stream with three literal bytes. */
static const BYTE szdd[] = {'S', 'Z', 'D', 'D', 0x88, 0xf0, 0x27, 0x33, 'A',
                            'e', 3,   0,   0,   0,    7,    'a',  'b',  'c'};

static int inspect_source(HMODULE dll, LPCSTR dir, LPCSTR stored, LPCSTR requested) {
    LOAD(SetupPromptForDiskA, UINT, HWND, LPCSTR, LPCSTR, LPCSTR, LPCSTR, LPCSTR, DWORD, LPSTR, DWORD,
         DWORD *);
    LOAD(SetupGetFileCompressionInfoExA, BOOL, LPCSTR, LPSTR, DWORD, DWORD *, DWORD *, DWORD *, UINT *);
    LOAD(SetupGetFileCompressionInfoA, DWORD, LPCSTR, LPSTR *, DWORD *, DWORD *, UINT *);
    LOAD(MyFree, void, void *);
    LOAD(FileExists, BOOL, LPCWSTR, WIN32_FIND_DATAW *);
    LOAD(OpenAndMapFileForRead, DWORD, LPCWSTR, DWORD *, HANDLE *, HANDLE *, void **);
    LOAD(UnmapAndCloseFile, BOOL, HANDLE, HANDLE, void *);
    DWORD required = 0, source_size = 0, target_size = 0;
    UINT kind = 0;
    char path[MAX_PATH] = {0};
    DWORD check_first = 0x100;
    CHECK(SetupPromptForDiskA(NULL, NULL, NULL, dir, "item.exe", NULL, check_first, NULL, 0, &required) == 0);
    CHECK(required == strlen(dir) + 1);
    CHECK(SetupPromptForDiskA(NULL, NULL, NULL, dir, "item.exe", NULL, check_first, path, required - 1,
                              &required) == 3);
    CHECK(!path[0] && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(SetupPromptForDiskA(NULL, NULL, NULL, dir, "item.exe", NULL, check_first, path, required,
                              &required) == 0);
    CHECK(!strcmp(path, dir));
    /* IDF_NOBROWSE and IDF_NOCOMPRESSED must reject the compressed alias. */
    CHECK(SetupPromptForDiskA(NULL, NULL, NULL, dir, "item.exe", NULL, check_first | 9, path, MAX_PATH,
                              &required) == 1);
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);

    CHECK(!SetupGetFileCompressionInfoExA(requested, NULL, 0, &required, NULL, NULL, NULL));
    CHECK(required == strlen(stored) + 1 && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(SetupGetFileCompressionInfoExA(requested, path, required, &required, &source_size, &target_size,
                                         &kind));
    CHECK(!strcmp(path, stored) && source_size == sizeof(szdd) && target_size == 3 && kind == 1);
    LPSTR name = NULL;
    CHECK(!SetupGetFileCompressionInfoA(requested, &name, &source_size, &target_size, &kind));
    BOOL matched = name && !strcmp(name, stored);
    MyFree(name);
    CHECK(matched && source_size == sizeof(szdd) && target_size == 3 && kind == 1);

    WCHAR wide[MAX_PATH];
    CHECK(MultiByteToWideChar(CP_ACP, 0, stored, -1, wide, MAX_PATH) > 0);
    WIN32_FIND_DATAW data;
    CHECK(FileExists(wide, &data) && data.nFileSizeLow == sizeof(szdd) && !data.nFileSizeHigh);
    HANDLE file = NULL, mapping = NULL;
    void *view = NULL;
    DWORD size = 0;
    CHECK(!OpenAndMapFileForRead(wide, &size, &file, &mapping, &view));
    matched = view && size == sizeof(szdd) && !memcmp(view, szdd, sizeof(szdd));
    CHECK(UnmapAndCloseFile(file, mapping, view));
    CHECK(matched);
    return 0;
}

static int inspect_file_log(HMODULE dll, LPCSTR filename) {
    LOAD(SetupInitializeFileLogA, HANDLE, LPCSTR, DWORD);
    LOAD(SetupInitializeFileLogW, HANDLE, LPCWSTR, DWORD);
    LOAD(SetupQueryFileLogA, BOOL, HANDLE, LPCSTR, LPCSTR, UINT, LPSTR, DWORD, DWORD *);
    LOAD(SetupQueryFileLogW, BOOL, HANDLE, LPCWSTR, LPCWSTR, UINT, LPWSTR, DWORD, DWORD *);
    LOAD(SetupTerminateFileLog, BOOL, HANDLE);
    LOAD(SetupLogFileA, BOOL, HANDLE, LPCSTR, LPCSTR, LPCSTR, DWORD, LPCSTR, LPCSTR, LPCSTR, DWORD);
    LOAD(SetupRemoveFileLogEntryW, BOOL, HANDLE, LPCWSTR, LPCWSTR);

    WCHAR name[MAX_PATH], wide[32] = {0x1357};
    CHECK(MultiByteToWideChar(CP_ACP, 0, filename, -1, name, MAX_PATH) > 0);
    HANDLE log = SetupInitializeFileLogW(name, 0);
    CHECK(log && log != INVALID_HANDLE_VALUE);
    CHECK(SetupLogFileA(log, "Media", "entry", "item.sys", 0xc01a, "tag", "Disk, 1", "info", 0));
    CHECK(SetupTerminateFileLog(log));
    log = SetupInitializeFileLogA(filename, 4); /* SPFILELOG_QUERYONLY */
    CHECK(log && log != INVALID_HANDLE_VALUE);

    DWORD need = 0;
    LPCWSTR section = L"files.winNT", target = L"\\windows\\DEST.sys";
    CHECK(SetupQueryFileLogW(log, section, target, 3, NULL, 0, &need));
    CHECK(need == sizeof(L"Setup, Media") / sizeof(WCHAR));
    CHECK(!SetupQueryFileLogW(log, section, target, 3, wide, need - 1, &need));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && wide[0] == 0x1357);
    CHECK(SetupQueryFileLogW(log, section, target, 3, wide, need, NULL));
    CHECK(!wcscmp(wide, L"Setup, Media"));

    char data[32];
    CHECK(SetupQueryFileLogA(log, "media", "ITEM.sys", 1, data, sizeof(data), &need));
    CHECK(!strcmp(data, "c01a"));
    CHECK(!SetupRemoveFileLogEntryW(log, L"Media", L"item.sys"));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    const char *values[] = {"original.sys", "af31", "media.tag"};
    for (UINT i = 0; i < 3; ++i) {
        CHECK(SetupQueryFileLogA(log, "Files.WinNt", "\\Windows\\dest.sys", i, data, sizeof(data), &need));
        CHECK(need == strlen(values[i]) + 1 && !strcmp(data, values[i]));
    }
    CHECK(!SetupQueryFileLogW(log, section, target, 5, NULL, 0, &need));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(SetupTerminateFileLog(log));
    CHECK(!SetupTerminateFileLog(log) && GetLastError() == ERROR_INVALID_HANDLE);
    log = SetupInitializeFileLogW(name, 0);
    CHECK(log && log != INVALID_HANDLE_VALUE);
    CHECK(SetupRemoveFileLogEntryW(log, L"Media", L"item.sys"));
    CHECK(!SetupQueryFileLogW(log, L"Media", L"item.sys", 1, NULL, 0, &need));
    CHECK(SetupRemoveFileLogEntryW(log, L"Media", NULL));
    CHECK(SetupTerminateFileLog(log));
    return 0;
}

static int reject_unknown_log(HMODULE dll, LPCSTR name) {
    LOAD(SetupInitializeFileLogA, HANDLE, LPCSTR, DWORD);
    static const char content[] = "[Unknown]\r\nitem = \"src\",\"f8\",\"private\"\r\n";
    HANDLE file = CreateFileA(name, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    DWORD n;
    CHECK(WriteFile(file, content, sizeof(content) - 1, &n, NULL) && n == sizeof(content) - 1);
    CHECK(CloseHandle(file));
    CHECK(SetupInitializeFileLogA(name, 0) == INVALID_HANDLE_VALUE && GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(SetupInitializeFileLogA(name, 2) == INVALID_HANDLE_VALUE && GetLastError() == ERROR_NOT_SUPPORTED);
    file = CreateFileA(name, GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    char data[sizeof(content)];
    CHECK(ReadFile(file, data, sizeof(data), &n, NULL) && n == sizeof(content) - 1);
    CHECK(CloseHandle(file));
    CHECK(!memcmp(data, content, n));
    return 0;
}

static int log_fixture(HMODULE dll, LPCSTR dir) {
    static const char content[] =
        "[Files.WinNt]\r\n"
        "\\Windows\\dest.sys = \"original.sys\",\"af31\",\"\\\",\"Setup, Media\",\"media.tag\"\r\n";
    char name[MAX_PATH];
    snprintf(name, MAX_PATH, "%s\\setup.log", dir);
    HANDLE file = CreateFileA(name, GENERIC_WRITE, 0, NULL, CREATE_NEW, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    DWORD n = 0;
    BOOL wrote = WriteFile(file, content, sizeof(content) - 1, &n, NULL) && n == sizeof(content) - 1;
    BOOL closed = CloseHandle(file);
    int status = wrote && closed ? inspect_file_log(dll, name) : 1;
    if (!status)
        status = reject_unknown_log(dll, name);
    BOOL deleted = DeleteFileA(name);
    CHECK(wrote && closed && deleted);
    return status;
}

static int metadata_checks(HMODULE dll) {
    char root[MAX_PATH], dir[MAX_PATH], stored[MAX_PATH], requested[MAX_PATH];
    DWORD n = GetTempPathA(MAX_PATH, root);
    CHECK(n && n < MAX_PATH - 64);
    snprintf(dir, MAX_PATH, "%spf-setup-%lu-%lu", root, GetCurrentProcessId(), GetTickCount());
    snprintf(stored, MAX_PATH, "%s\\item.ex_", dir);
    snprintf(requested, MAX_PATH, "%s\\item.exe", dir);
    CHECK(CreateDirectoryA(dir, NULL));
    HANDLE file = CreateFileA(stored, GENERIC_WRITE, 0, NULL, CREATE_NEW, 0, NULL);
    if (file == INVALID_HANDLE_VALUE) {
        RemoveDirectoryA(dir);
        return 1;
    }
    BOOL wrote = WriteFile(file, szdd, sizeof(szdd), &n, NULL) && n == sizeof(szdd);
    BOOL closed = CloseHandle(file);
    int status = wrote && closed ? inspect_source(dll, dir, stored, requested) : 1;
    BOOL deleted = DeleteFileA(stored);
    if (!status && deleted)
        status = log_fixture(dll, dir);
    BOOL removed = RemoveDirectoryA(dir);
    CHECK(wrote && closed && deleted && removed);
    return status;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"setupapi.dll");
    CHECK(dll);
    CHECK(!table_checks(dll));
    CHECK(!disk_checks(dll));
    CHECK(!queue_checks(dll));
    CHECK(!temporary_sources(dll));
    CHECK(!context_checks(dll));
    CHECK(!metadata_checks(dll));
    CHECK(FreeLibrary(dll));
    puts("setup tools ok");
    puts("PASS setup_tools");
    return 0;
}
