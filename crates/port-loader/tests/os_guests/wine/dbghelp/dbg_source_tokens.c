#define PROBE_SOURCE_TARGETS 1
// Win64 guest for explicit, in-memory DbgHelp source index metadata.
// No source file, symbol provider or external command is needed.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdio.h>
#include <dbghelp.h>

#define BASE UINT64_C(0x127500000)
#define SESSION ((HANDLE)(uintptr_t)0x6732)
#define BIND(name, type)                                      \
    type p_##name = (type)(void *)GetProcAddress(dbg, #name); \
    CHECK(p_##name)
_Static_assert(sizeof(size_t) == 8 && sizeof(DWORD) == 4 && sizeof(PVOID) == 8, "Win64 source ABI");
typedef BOOL(WINAPI *AddA)(HANDLE, ULONG64, PCSTR, PBYTE, size_t);
typedef BOOL(WINAPI *AddW)(HANDLE, ULONG64, PCWSTR, PBYTE, size_t);
typedef BOOL(WINAPI *TokenA)(HANDLE, ULONG64, PCSTR, PVOID *, DWORD *);
typedef BOOL(WINAPI *TokenW)(HANDLE, ULONG64, PCWSTR, PVOID *, DWORD *);
typedef BOOL(WINAPI *ValueA)(HANDLE, PVOID, PCSTR, PCSTR, PSTR, DWORD);
typedef BOOL(WINAPI *ValueW)(HANDLE, PVOID, PCWSTR, PCWSTR, PWSTR, DWORD);
typedef BOOL(CALLBACK *Row)(PVOID, size_t);
typedef BOOL(WINAPI *Enumerate)(HANDLE, ULONG64, Row);
#ifdef PROBE_SOURCE_TARGETS
typedef BOOL(WINAPI *FileA)(HANDLE, ULONG64, PCSTR, PCSTR, PSTR, DWORD);
typedef BOOL(WINAPI *FileW)(HANDLE, ULONG64, PCWSTR, PCWSTR, PWSTR, DWORD);
typedef BOOL(WINAPI *CacheA)(HANDLE, PVOID, PCSTR, PSTR, DWORD);
typedef BOOL(WINAPI *CacheW)(HANDLE, PVOID, PCWSTR, PWSTR, DWORD);
#endif

static const char stream[] = "SRCSRV: ini --------------------------------\r\n"
                             "VERSION=1\r\n"
                             "VERCTRL=local-fixture\r\n"
                             "SRCSRV: variables --------------------------\r\n"
                             "SRCSRVTRG=%targ%\\%var2%\\%var3%\r\n"
                             "Label=%var2%/rev-%VAR4%\r\n"
                             "SRCSRV: source files -----------------------\r\n"
                             "C:\\src\\file.c*alpha*src/file.c*3\r\n"
                             "C:\\other\\file.c*beta*other/file.c*7\r\n"
                             "C:\\src\\third.h*gamma*src/third.h*9\r\n"
                             "SRCSRV: end --------------------------------\r\n";

static unsigned int calls, failures;
static ValueA value;
static BOOL CALLBACK row(PVOID token, size_t count) {
    char out[32] = {0};
    const char *labels[] = {"alpha/rev-3", "beta/rev-7"};
    if (calls >= 2 || !count || !value(SESSION, token, NULL, "Label", out, sizeof(out)) ||
        strcmp(out, labels[calls])) {
        ++failures;
        return FALSE;
    }
    return ++calls < 2;
}

int main(void) {
    HMODULE dbg = LoadLibraryW(L"dbghelp.dll");
    CHECK(dbg);
    BIND(SymInitialize, __typeof__(&SymInitialize));
    BIND(SymCleanup, __typeof__(&SymCleanup));
    BIND(SymLoadModuleEx, __typeof__(&SymLoadModuleEx));
    BIND(SymUnloadModule64, __typeof__(&SymUnloadModule64));
    BIND(SymAddSourceStream, AddA);
    BIND(SymAddSourceStreamA, AddA);
    BIND(SymAddSourceStreamW, AddW);
    BIND(SymGetSourceFileToken, TokenA);
    BIND(SymGetSourceFileTokenW, TokenW);
    BIND(SymGetSourceVarFromToken, ValueA);
    BIND(SymGetSourceVarFromTokenW, ValueW);
    BIND(SymEnumSourceFileTokens, Enumerate);
#ifdef PROBE_SOURCE_TARGETS
    BIND(SymGetSourceFile, FileA);
    BIND(SymGetSourceFileW, FileW);
    BIND(SymGetSourceFileFromToken, CacheA);
    BIND(SymGetSourceFileFromTokenW, CacheW);
#endif
    CHECK(p_SymAddSourceStream == p_SymAddSourceStreamA);
    CHECK(p_SymInitialize(SESSION, ".", FALSE));
    CHECK(p_SymLoadModuleEx(SESSION, NULL, "tokens.dll", NULL, BASE, 0x1000, NULL, SLMFLAG_VIRTUAL) == BASE);
    CHECK(!p_SymAddSourceStream(SESSION, BASE, NULL, NULL, 0));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    BYTE data[1 + sizeof(stream)];
    memcpy(data + 1, stream, sizeof(stream));
    CHECK(!p_SymAddSourceStream(SESSION, BASE, NULL, data + 1, UINT64_C(0x100000000) + sizeof(stream)));
    CHECK(GetLastError() == ERROR_BAD_LENGTH);
    CHECK(p_SymAddSourceStreamA(SESSION, BASE, "missing.txt", data + 1, sizeof(stream)));
    memset(data, 0xcc, sizeof(data));
    BYTE odd[16];
    memset(odd, 0xa5, sizeof(odd));
    CHECK(p_SymGetSourceFileToken(SESSION, BASE, "c:/src/file.c", (PVOID *)(odd + 1), (DWORD *)(odd + 11)));
    CHECK(odd[0] == 0xa5 && odd[9] == 0xa5 && odd[10] == 0xa5 && odd[15] == 0xa5);
    PVOID token = NULL;
    DWORD n = 0;
    memcpy(&token, odd + 1, 8);
    memcpy(&n, odd + 11, 4);
    BYTE copied[129];
    CHECK(token && n && n <= sizeof(copied) - 1);
    memcpy(copied + 1, token, n);

    char text[32];
    memset(text, 0xab, sizeof(text));
    CHECK(!p_SymGetSourceVarFromToken(SESSION, copied + 1, NULL, "VAR2", text + 1, 5));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && (BYTE)text[1] == 0xab);
    CHECK(p_SymGetSourceVarFromToken(SESSION, copied + 1, NULL, "var2", text + 1, 6));
    CHECK(!strcmp(text + 1, "alpha") && (BYTE)text[0] == 0xab && (BYTE)text[7] == 0xab);
    CHECK(!p_SymGetSourceVarFromToken(SESSION, token, NULL, "SRCSRVTRG", text, sizeof(text)));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!p_SymGetSourceFileToken(SESSION, BASE, "C:\\missing\\file.c", &token, &n));

    value = p_SymGetSourceVarFromToken;
    CHECK(p_SymEnumSourceFileTokens(SESSION, BASE, row));
    CHECK(calls == 2 && !failures);

    WCHAR tmp[MAX_PATH], file[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, tmp) && GetTempFileNameW(tmp, L"idx", 0, file));
    HANDLE h = CreateFileW(file, GENERIC_WRITE, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(h, stream, sizeof(stream) - 1, &written, NULL) && written == sizeof(stream) - 1);
    CHECK(CloseHandle(h));
    CHECK(p_SymAddSourceStreamW(SESSION, BASE, file, NULL, 0));
    CHECK(!p_SymGetSourceVarFromToken(SESSION, copied + 1, NULL, "var1", text, sizeof(text)));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(p_SymGetSourceFileTokenW(SESSION, BASE, L"C:\\other\\file.c", &token, &n));
    WCHAR wide[32] = {0};
    CHECK(p_SymGetSourceVarFromTokenW(SESSION, token, NULL, L"LABEL", wide, 32));
    CHECK(!wcscmp(wide, L"beta/rev-7"));
#ifdef PROBE_SOURCE_TARGETS
    char target[MAX_PATH], returned[MAX_PATH + 2], metadata[1024];
    WCHAR name[MAX_PATH];
    CHECK(!p_SymGetSourceFileFromToken(SESSION, token, NULL, returned, MAX_PATH));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(WideCharToMultiByte(CP_UTF8, 0, file, -1, target, MAX_PATH, NULL, NULL));
    const char *leaf = strrchr(target, '\\');
    CHECK(leaf && leaf > target + 2 && leaf[1]);
    int bytes = snprintf(metadata, sizeof(metadata),
                         "SRCSRV: ini ---\nVERSION=1\nSRCSRV: variables ---\n"
                         "SRCSRVTRG=%.*s\\%%var2%%\nSRCSRV: source files ---\n"
                         "C:\\src\\file.c*%s\nSRCSRV: end ---\n",
                         (int)(leaf - target), target, leaf + 1);
    CHECK(bytes > 0 && (size_t)bytes < sizeof(metadata));
    CHECK(p_SymAddSourceStream(SESSION, BASE, NULL, (PBYTE)metadata, (size_t)bytes));
    CHECK(p_SymGetSourceFileToken(SESSION, BASE, "c:/src/file.c", &token, &n));
    CHECK(n && n < sizeof(copied));
    memcpy(copied + 1, token, n);
    memset(returned, 0xab, sizeof(returned));
    DWORD capacity = (DWORD)strlen(target) + 1;
    CHECK(!p_SymGetSourceFile(SESSION, BASE, NULL, "c:/src/file.c", returned + 1, capacity - 1));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && (BYTE)returned[1] == 0xab);
    CHECK(p_SymGetSourceFile(SESSION, BASE, NULL, "c:/src/file.c", returned + 1, capacity));
    CHECK(!strcmp(returned + 1, target) && (BYTE)returned[0] == 0xab && (BYTE)returned[capacity + 1] == 0xab);
    CHECK(p_SymGetSourceFileW(SESSION, BASE, NULL, L"c:/src/file.c", name, MAX_PATH));
    CHECK(!wcscmp(name, file));
    CHECK(p_SymGetSourceFileFromToken(SESSION, copied + 1, NULL, returned, MAX_PATH));
    CHECK(!strcmp(returned, target));
    name[0] = 0;
    CHECK(p_SymGetSourceFileFromTokenW(SESSION, copied + 1, NULL, name, MAX_PATH));
    CHECK(!wcscmp(name, file));
#endif
    CHECK(DeleteFileW(file));
#ifdef PROBE_SOURCE_TARGETS
    CHECK(!p_SymGetSourceFileFromTokenW(SESSION, copied + 1, NULL, name, MAX_PATH));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    CHECK(GetFileAttributesW(file) == INVALID_FILE_ATTRIBUTES);
#endif
    CHECK(p_SymUnloadModule64(SESSION, BASE));
    CHECK(!p_SymEnumSourceFileTokens(SESSION, BASE, row));
    CHECK(GetLastError() == ERROR_MOD_NOT_FOUND);
    CHECK(p_SymCleanup(SESSION) && FreeLibrary(dbg));
    puts("PASS dbg_source_tokens");
    return 0;
}
