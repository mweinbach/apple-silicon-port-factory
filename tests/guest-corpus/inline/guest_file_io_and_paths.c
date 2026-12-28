
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <wchar.h>

#define CHECK(cond, msg) do { \
    if (!(cond)) { \
        fprintf(stderr, "FAIL: %s (line %d, err=%lu)\n", (msg), __LINE__, (unsigned long)GetLastError()); \
        fflush(stderr); \
        ExitProcess(1); \
    } \
} while (0)

int main(void) {
    WCHAR temp_root[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_root);
    CHECK(tlen > 0 && tlen < MAX_PATH - 64, "GetTempPathW");
    CHECK(temp_root[tlen - 1] == L'\\', "GetTempPathW ends with backslash");

    WCHAR base_dir[MAX_PATH];
    WCHAR sub_dir[MAX_PATH];
    swprintf(base_dir, MAX_PATH, L"%lsport_file_corpus", temp_root);
    swprintf(sub_dir, MAX_PATH, L"%ls\\sub", base_dir);
    CHECK(CreateDirectoryW(base_dir, NULL), "CreateDirectoryW base");
    CHECK(CreateDirectoryW(sub_dir, NULL), "CreateDirectoryW sub");

    /* 1. CreateFileW, WriteFile, SetFilePointerEx, GetFileSizeEx, ReadFile, CREATE_NEW */
    WCHAR f1[MAX_PATH];
    swprintf(f1, MAX_PATH, L"%ls\\alpha.dat", sub_dir);
    HANDLE h = CreateFileW(f1, GENERIC_READ | GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE, "CreateFileW CREATE_ALWAYS");
    const char data[] = "0123456789ABCDEF-WIN32-FILE";
    const DWORD dlen = (DWORD)(sizeof(data) - 1);
    DWORD nw = 0;
    CHECK(WriteFile(h, data, dlen, &nw, NULL) && nw == dlen, "WriteFile");
    CHECK(FlushFileBuffers(h), "FlushFileBuffers");

    LARGE_INTEGER fsz;
    CHECK(GetFileSizeEx(h, &fsz) && fsz.QuadPart == (LONGLONG)dlen, "GetFileSizeEx");

    LARGE_INTEGER dist, pos;
    dist.QuadPart = 10;
    CHECK(SetFilePointerEx(h, dist, &pos, FILE_BEGIN) && pos.QuadPart == 10, "SetFilePointerEx FILE_BEGIN");
    char part[16];
    DWORD nr = 0;
    CHECK(ReadFile(h, part, 6, &nr, NULL) && nr == 6 && memcmp(part, "ABCDEF", 6) == 0, "ReadFile slice at offset 10");

    dist.QuadPart = -4;
    CHECK(SetFilePointerEx(h, dist, &pos, FILE_END) && pos.QuadPart == (LONGLONG)(dlen - 4), "SetFilePointerEx FILE_END");
    CHECK(ReadFile(h, part, 4, &nr, NULL) && nr == 4 && memcmp(part, "FILE", 4) == 0, "ReadFile tail");
    CloseHandle(h);

    HANDLE dup = CreateFileW(f1, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(dup == INVALID_HANDLE_VALUE && GetLastError() == ERROR_FILE_EXISTS, "CREATE_NEW fails with ERROR_FILE_EXISTS");
    printf("CORPUS_FILE: create_write_seek_read ok\n");

    /* 2. Attributes, FindFirstFileW/FindNextFileW, MoveFileExW */
    WIN32_FILE_ATTRIBUTE_DATA fad;
    CHECK(GetFileAttributesExW(sub_dir, GetFileExInfoStandard, &fad), "GetFileAttributesExW dir");
    CHECK((fad.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0, "dir has FILE_ATTRIBUTE_DIRECTORY");
    CHECK(GetFileAttributesExW(f1, GetFileExInfoStandard, &fad), "GetFileAttributesExW file");
    CHECK((fad.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) == 0 && fad.nFileSizeLow == dlen, "file attr + size");

    WCHAR f2[MAX_PATH];
    swprintf(f2, MAX_PATH, L"%ls\\beta.dat", sub_dir);
    HANDLE h2 = CreateFileW(f2, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h2 != INVALID_HANDLE_VALUE, "create beta.dat");
    CHECK(WriteFile(h2, "BETA", 4, &nw, NULL) && nw == 4, "write beta.dat");
    CloseHandle(h2);

    WCHAR pattern[MAX_PATH];
    swprintf(pattern, MAX_PATH, L"%ls\\*.dat", sub_dir);
    WIN32_FIND_DATAW fd;
    HANDLE hf = FindFirstFileW(pattern, &fd);
    CHECK(hf != INVALID_HANDLE_VALUE, "FindFirstFileW *.dat");
    int saw_alpha = 0, saw_beta = 0;
    do {
        if (wcscmp(fd.cFileName, L"alpha.dat") == 0) saw_alpha = 1;
        if (wcscmp(fd.cFileName, L"beta.dat") == 0) saw_beta = 1;
    } while (FindNextFileW(hf, &fd));
    CHECK(GetLastError() == ERROR_NO_MORE_FILES, "FindNextFileW ended with ERROR_NO_MORE_FILES");
    FindClose(hf);
    CHECK(saw_alpha && saw_beta, "FindFirstFileW enumerated alpha.dat and beta.dat");

    WCHAR f3[MAX_PATH];
    swprintf(f3, MAX_PATH, L"%ls\\gamma.dat", sub_dir);
    CHECK(MoveFileExW(f2, f3, MOVEFILE_REPLACE_EXISTING), "MoveFileExW beta -> gamma");
    CHECK(GetFileAttributesW(f2) == INVALID_FILE_ATTRIBUTES, "old beta.dat gone");
    CHECK(GetFileAttributesW(f3) != INVALID_FILE_ATTRIBUTES, "new gamma.dat exists");
    printf("CORPUS_FILE: attrs_find_move ok\n");

    /* 3. Path normalization: .., forward slashes, \\?\ extended-length prefix */
    WCHAR rel_path[MAX_PATH];
    swprintf(rel_path, MAX_PATH, L"%ls\\sub\\..\\sub\\alpha.dat", base_dir);
    WCHAR full_path[MAX_PATH];
    DWORD flen = GetFullPathNameW(rel_path, MAX_PATH, full_path, NULL);
    CHECK(flen > 0 && wcsstr(full_path, L"..") == NULL, "GetFullPathNameW collapsed ..");

    WCHAR slash_path[MAX_PATH];
    wcscpy(slash_path, f1);
    for (WCHAR *p = slash_path; *p; ++p) {
        if (*p == L'\\') *p = L'/';
    }
    HANDLE hs = CreateFileW(slash_path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(hs != INVALID_HANDLE_VALUE, "CreateFileW forward-slash path");
    char checkbuf[64];
    CHECK(ReadFile(hs, checkbuf, dlen, &nr, NULL) && nr == dlen && memcmp(checkbuf, data, dlen) == 0, "forward-slash content");
    CloseHandle(hs);

    WCHAR ext_path[MAX_PATH + 8];
    swprintf(ext_path, MAX_PATH + 8, L"\\\\?\\%ls", full_path);
    HANDLE he = CreateFileW(ext_path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(he != INVALID_HANDLE_VALUE, "CreateFileW \\\\?\\ extended path");
    CHECK(ReadFile(he, checkbuf, dlen, &nr, NULL) && nr == dlen && memcmp(checkbuf, data, dlen) == 0, "\\\\?\\ content");
    CloseHandle(he);

    CHECK(DeleteFileW(f1), "DeleteFileW alpha.dat");
    CHECK(DeleteFileW(f3), "DeleteFileW gamma.dat");
    CHECK(RemoveDirectoryW(sub_dir), "RemoveDirectoryW sub");
    CHECK(RemoveDirectoryW(base_dir), "RemoveDirectoryW base");
    printf("CORPUS_FILE: path_forms_and_cleanup ok\n");
    printf("CORPUS_FILE: PASS ALL\n");
    fflush(stdout);
    return 0;
}
