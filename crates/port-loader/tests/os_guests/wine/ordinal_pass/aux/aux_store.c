// Verify an isolated local symbol store, with no registered symbol server.
#undef _WIN32_WINNT
#include "check.h"
#include <dbghelp.h>
#define BIND(name) __typeof__(&name) p_##name = (void *)GetProcAddress(dll, #name); CHECK(p_##name)

static BOOL exchange(const char *name, IMAGE_SEPARATE_DEBUG_HEADER *bytes, BOOL put) {
    HANDLE h = CreateFileA(name, put ? GENERIC_WRITE : GENERIC_READ, 0, NULL,
                           put ? CREATE_ALWAYS : OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return FALSE;
    DWORD n = 0;
    BOOL ok = put ? WriteFile(h, bytes, sizeof(*bytes), &n, NULL) : ReadFile(h, bytes, sizeof(*bytes), &n, NULL);
    return CloseHandle(h) && ok && n == sizeof(*bytes);
}
static BOOL remove_parent(char *name) {
    char *slash = strrchr(name, '\\');
    if (!slash) return FALSE;
    *slash = 0;
    return RemoveDirectoryA(name);
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"dbghelp.dll");
    CHECK(dll);
    BIND(SymInitialize); BIND(SymCleanup); BIND(SymSrvStoreFile); BIND(SymSrvStoreFileW);
    BIND(SymSrvStoreSupplement); BIND(SymSrvStoreSupplementW); BIND(SymSrvGetSupplement);
    char temp[MAX_PATH], dir[MAX_PATH], store[MAX_PATH], path[MAX_PATH], source[MAX_PATH], expected[MAX_PATH];
    CHECK(GetTempPathA(MAX_PATH, temp) && GetTempFileNameA(temp, "srv", 0, dir));
    CHECK(strlen(dir) + 48 < MAX_PATH && DeleteFileA(dir) && CreateDirectoryA(dir, NULL));
    snprintf(store, MAX_PATH, "%s\\cache", dir);
    CHECK(CreateDirectoryA(store, NULL));
    snprintf(path, MAX_PATH, "srv*%s", store);
    snprintf(source, MAX_PATH, "%s\\test.dbg", dir);
    snprintf(expected, MAX_PATH, "%s\\test.dbg\\000000322000\\test.dbg", store);
    IMAGE_SEPARATE_DEBUG_HEADER header = {0}, readback;
    header.Signature = IMAGE_SEPARATE_DEBUG_SIGNATURE;
    header.TimeDateStamp = 50;
    header.SizeOfImage = 8192;
    header.Machine = IMAGE_FILE_MACHINE_AMD64;
    CHECK(exchange(source, &header, TRUE));
    HANDLE token = (HANDLE)(uintptr_t)0xa78102;
    CHECK(p_SymInitialize(token, path, FALSE));
    PCSTR result = p_SymSrvStoreFile(token, NULL, source, SYMSTOREOPT_RETURNINDEX);
    CHECK(result && !strcmp(result, "000000322000"));
    CHECK(GetFileAttributesA(expected) == INVALID_FILE_ATTRIBUTES);
    result = p_SymSrvStoreFile(token, NULL, source, 0);
    CHECK(result && !strcmp(result, expected));
    CHECK(!p_SymSrvStoreFile(token, NULL, source, 0) && GetLastError() == ERROR_FILE_EXISTS);
    WCHAR wide[MAX_PATH];
    CHECK(MultiByteToWideChar(CP_UTF8, 0, source, -1, wide, MAX_PATH));
    header.CheckSum = 42;
    CHECK(exchange(source, &header, TRUE));
    CHECK(p_SymSrvStoreFileW(token, NULL, wide, SYMSTOREOPT_PASS_IF_EXISTS));
    CHECK(exchange(expected, &readback, FALSE) && readback.CheckSum == 0);
    CHECK(p_SymSrvStoreFileW(token, NULL, wide, SYMSTOREOPT_OVERWRITE));
    CHECK(exchange(expected, &readback, FALSE) && readback.CheckSum == 42);
    CHECK(!p_SymSrvStoreSupplement(token, NULL, "..", source, 0));
    CHECK(p_SymSrvStoreSupplementW(token, NULL, L"module", wide, 0));
    result = p_SymSrvGetSupplement(token, NULL, "module", "test.dbg");
    char supplement[MAX_PATH];
    snprintf(supplement, MAX_PATH, "%s\\supplement\\module\\dbg\\test.dbg", store);
    CHECK(result && !strcmp(result, supplement));
    CHECK(p_SymCleanup(token));
    CHECK(!p_SymSrvStoreFile(token, path, source, 0) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(DeleteFileA(source) && DeleteFileA(expected) && DeleteFileA(supplement));
    CHECK(remove_parent(expected) && remove_parent(expected));
    CHECK(remove_parent(supplement) && remove_parent(supplement) && remove_parent(supplement));
    CHECK(RemoveDirectoryA(store) && RemoveDirectoryA(dir));
    puts("PASS aux_store");
    return 0;
}
