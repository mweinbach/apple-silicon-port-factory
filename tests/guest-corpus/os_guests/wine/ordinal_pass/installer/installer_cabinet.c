// Single uncompressed CAB 1.3 member. All paths are below a private guest temp directory.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef struct file_entry {
    char *name;
    struct file_entry *next;
    BOOL selected;
} file_entry;

typedef struct {
    int bytes;
    int error[3];
    file_entry *files;
    int count;
    int operation;
    char destination[MAX_PATH];
    char current[MAX_PATH];
    char reserved[MAX_PATH];
    file_entry *filters;
} session;

_Static_assert(sizeof(session) == 824 && offsetof(session, filters) == 816 &&
               offsetof(session, files) == 16 && sizeof(file_entry) == 24, "Win64 SESSION");
typedef HRESULT (WINAPI *extract_fn)(session *, LPCSTR);
typedef VOID (WINAPI *cleanup_fn)(session *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE cabinet = LoadLibraryW(L"cabinet.dll");
    CHECK(cabinet);
    extract_fn extract = (void *)GetProcAddress(cabinet, "Extract");
    cleanup_fn cleanup = (void *)GetProcAddress(cabinet, "DeleteExtractedFiles");
    CHECK(extract && (void *)extract == (void *)GetProcAddress(cabinet, MAKEINTRESOURCEA(3)));
    CHECK(cleanup && (void *)cleanup == (void *)GetProcAddress(cabinet, MAKEINTRESOURCEA(4)));
    char root[MAX_PATH], dir[MAX_PATH], source[MAX_PATH], target[MAX_PATH];
    DWORD count = GetTempPathA(MAX_PATH, root);
    CHECK(count && count < MAX_PATH - 15);
    CHECK(GetTempFileNameA(root, "cab", 0, dir));
    CHECK(DeleteFileA(dir) && CreateDirectoryA(dir, NULL));
    CHECK((unsigned)snprintf(source, MAX_PATH, "%s\\input.cab", dir) < MAX_PATH);
    CHECK((unsigned)snprintf(target, MAX_PATH, "%s\\a.txt", dir) < MAX_PATH);
    BYTE data[78] = {0};
    memcpy(data, "MSCF", 4);
    data[8] = sizeof(data);
    data[16] = 44;
    data[24] = 3;
    data[25] = data[26] = data[28] = data[40] = 1;
    data[36] = 66;
    data[44] = 4;
    memcpy(data + 60, "a.txt", 6);
    data[70] = data[72] = 4;
    memcpy(data + 74, "test", 4);
    HANDLE h = CreateFileA(source, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(h, data, sizeof(data), &count, NULL) && count == sizeof(data));
    CHECK(CloseHandle(h));
    for (int operation = 1; operation <= 3; operation += 2) {
        session s = {0};
        memcpy(s.destination, dir, strlen(dir) + 1);
        s.operation = operation;
        CHECK(extract(&s, source) == S_OK);
        CHECK(s.count == 1 && s.files && s.bytes == 4 && !s.files->next);
        CHECK(!strcmp(s.files->name, "a.txt"));
        if (operation == 3) {
            h = CreateFileA(target, GENERIC_READ, 0, NULL, OPEN_EXISTING, 0, NULL);
            CHECK(h != INVALID_HANDLE_VALUE);
            BYTE content[5] = {0};
            CHECK(ReadFile(h, content, sizeof(content), &count, NULL) && count == 4);
            CHECK(!memcmp(content, "test", 4) && CloseHandle(h));
        } else CHECK(GetFileAttributesA(target) == INVALID_FILE_ATTRIBUTES);
        SetLastError(0x88a5);
        cleanup(&s);
        CHECK(!s.files && GetLastError() == 0x88a5);
        CHECK(s.count == 1 && s.bytes == 4 && s.operation == operation);
        cleanup(&s);
        CHECK(!s.files && GetFileAttributesA(target) == INVALID_FILE_ATTRIBUTES);
    }
    CHECK(DeleteFileA(source) && RemoveDirectoryA(dir));
    puts("PASS installer_cabinet");
    return 0;
}
