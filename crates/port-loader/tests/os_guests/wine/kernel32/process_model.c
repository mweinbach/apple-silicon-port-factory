// Standalone x64 probe. Compile with the project's tests/os_guests include directory.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(result, symbol, ...)                                                     \
    result(WINAPI *p##symbol)(__VA_ARGS__) = (void *)GetProcAddress(kernel, #symbol); \
    CHECK(p##symbol != NULL)

typedef struct {
    UINT32 reserved, architecture;
    UINT64 version;
    WCHAR *name, *publisher, *resource, *publisher_id;
} TestPackageId;

static int appmodel(HMODULE kernel) {
    BIND(LONG, PackageIdFromFullName, LPCWSTR, UINT32, UINT32 *, BYTE *);
    BIND(LONG, PackageFullNameFromId, const TestPackageId *, UINT32 *, LPWSTR);
    BIND(LONG, GetCurrentApplicationUserModelId, UINT32 *, LPWSTR);
    BIND(LONG, GetCurrentPackageInfo, UINT32, UINT32 *, BYTE *, UINT32 *);
    BIND(LONG, GetPackagesByPackageFamily, LPCWSTR, UINT32 *, LPWSTR *, UINT32 *, LPWSTR);
    BIND(LONG, AppPolicyGetMediaFoundationCodecLoading, HANDLE, UINT32 *);
    BIND(LONG, AppPolicyGetWindowingModel, HANDLE, UINT32 *);

    const WCHAR full[] = L"name_1.2.3.4_x64__0mk95qz5wh294";
    BYTE idbuf[128], outbuf[128];
    UINT32 size = 0;
    CHECK(sizeof(TestPackageId) == 48);
    CHECK(pPackageIdFromFullName(full, 0, &size, NULL) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(size == 48 + 2 * (5 + 1 + 14));
    memset(idbuf, 0x5a, sizeof(idbuf));
    CHECK(!pPackageIdFromFullName(full, 0, &size, idbuf + 1));
    CHECK(idbuf[0] == 0x5a && idbuf[size + 1] == 0x5a);
    TestPackageId id;
    memcpy(&id, idbuf + 1, sizeof(id));
    CHECK(id.architecture == 9 && id.version == 0x0001000200030004ULL);
    CHECK((BYTE *)id.name == idbuf + 49 && id.publisher == NULL);
    CHECK((BYTE *)id.resource == idbuf + 59 && (BYTE *)id.publisher_id == idbuf + 61);
    CHECK(!memcmp(id.name, L"name", 10) && !memcmp(id.publisher_id, L"0mk95qz5wh294", 28));
    size = 0;
    CHECK(pPackageFullNameFromId((void *)(idbuf + 1), &size, NULL) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(size == sizeof(full) / sizeof(WCHAR));
    memset(outbuf, 0x7e, sizeof(outbuf));
    --size;
    CHECK(pPackageFullNameFromId(&id, &size, (void *)(outbuf + 1)) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(size == sizeof(full) / sizeof(WCHAR) && outbuf[1] == 0x7e);
    id.publisher = L"publisher";
    id.publisher_id = NULL;
    CHECK(!pPackageFullNameFromId(&id, &size, (void *)(outbuf + 1)));
    CHECK(!memcmp(outbuf + 1, full, sizeof(full)));
    CHECK(outbuf[0] == 0x7e && outbuf[sizeof(full) + 1] == 0x7e);
    CHECK(pPackageIdFromFullName(L"name_1.2.3_x64__0mk95qz5wh294", 0, &size, idbuf) ==
          ERROR_INVALID_PARAMETER);
    UINT32 count = 1;
    WCHAR backing[10] = L"guard";
    LPWSTR name = backing;
    size = 10;
    CHECK(pGetCurrentPackageInfo(0, &size, idbuf, &count) == 15700);
    CHECK(pGetCurrentApplicationUserModelId(&size, backing) == 15703);
    CHECK(size == 10 && count == 1);
    CHECK(!pGetPackagesByPackageFamily(L"name_0mk95qz5wh294", &count, &name, &size, backing));
    CHECK(!size && !count && name == backing && !wcscmp(backing, L"guard"));
    UINT32 policy = 99;
    CHECK(!pAppPolicyGetWindowingModel((HANDLE)(LONG_PTR)-4, &policy) && policy == 2);
    CHECK(!pAppPolicyGetMediaFoundationCodecLoading((HANDLE)(LONG_PTR)-4, &policy) && policy == 0);
    CHECK(pAppPolicyGetMediaFoundationCodecLoading(NULL, &policy) == ERROR_INVALID_PARAMETER);
    return 0;
}

static int restart(HMODULE kernel) {
    BIND(HRESULT, RegisterApplicationRestart, LPCWSTR, DWORD);
    BIND(HRESULT, GetApplicationRestartSettings, HANDLE, LPWSTR, DWORD *, DWORD *);
    BIND(HRESULT, UnregisterApplicationRestart, void);
    HANDLE self = GetCurrentProcess();
    WCHAR input[] = L"--resume";
    DWORD size = 0, flags = 0;
    CHECK(pRegisterApplicationRestart(input, 9) == S_OK);
    input[0] = 0;
    CHECK(pGetApplicationRestartSettings(self, NULL, &size, &flags) == S_OK);
    CHECK(size == 9 && flags == 9);
    BYTE output[24];
    memset(output, 0xcc, sizeof(output));
    --size;
    CHECK(pGetApplicationRestartSettings(self, (void *)(output + 1), &size, NULL) ==
          HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER));
    CHECK(size == 9 && output[1] == 0xcc);
    CHECK(pGetApplicationRestartSettings(self, (void *)(output + 1), &size, NULL) == S_OK);
    CHECK(!memcmp(output + 1, L"--resume", 18) && output[0] == 0xcc && output[19] == 0xcc);
    CHECK(pUnregisterApplicationRestart() == S_OK);
    CHECK(pGetApplicationRestartSettings(self, (void *)(output + 1), &size, NULL) ==
          HRESULT_FROM_WIN32(ERROR_NOT_FOUND));
    return 0;
}

static int binary_type(HMODULE kernel) {
    BIND(BOOL, GetBinaryTypeA, LPCSTR, DWORD *);
    BIND(BOOL, GetBinaryTypeW, LPCWSTR, DWORD *);
    BIND(BOOL, GetBinaryType, LPCSTR, DWORD *);
    WCHAR wide[MAX_PATH];
    char narrow[MAX_PATH];
    DWORD kind = 99;
    CHECK(GetModuleFileNameW(NULL, wide, MAX_PATH));
    CHECK(GetModuleFileNameA(NULL, narrow, MAX_PATH));
    CHECK(pGetBinaryTypeW(wide, &kind) && kind == 6);
    CHECK(pGetBinaryTypeA(narrow, &kind) && kind == 6);
    CHECK(pGetBinaryType(narrow, &kind) && kind == 6);
    CHECK(!pGetBinaryTypeA(NULL, &kind) && kind == 6);
    return 0;
}

static int process_queries(HMODULE kernel) {
    BIND(BOOL, IsWow64Process, HANDLE, BOOL *);
    BIND(BOOL, IsWow64Process2, HANDLE, USHORT *, USHORT *);
    BIND(BOOL, GetProcessInformation, HANDLE, ULONG, void *, DWORD);
    BIND(BOOL, K32GetProcessMemoryInfo, HANDLE, void *, DWORD);
    BIND(DWORD, GetProcessVersion, DWORD);
    BIND(DWORD, GetProcessFlags, DWORD);
    BIND(BOOL, ProcessIdToSessionId, DWORD, DWORD *);
    HANDLE self = GetCurrentProcess();
    BOOL wow = TRUE;
    USHORT machine = 0xffff, native = 0xffff;
    CHECK(pIsWow64Process(self, &wow) && !wow);
    CHECK(pIsWow64Process2(self, &machine, &native));
    CHECK(machine == 0 && native == IMAGE_FILE_MACHINE_AMD64);
    CHECK(pIsWow64Process2(self, &machine, NULL));
    BYTE buf[90];
    memset(buf, 0xa5, sizeof(buf));
    CHECK(!pGetProcessInformation(self, 9, buf + 1, 7));
    CHECK(GetLastError() == ERROR_BAD_LENGTH && buf[1] == 0xa5);
    CHECK(pGetProcessInformation(self, 9, buf + 1, 8));
    const BYTE expected[] = {0xa5, 0x64, 0x86, 0, 0, 3, 0, 0, 0, 0xa5};
    CHECK(!memcmp(buf, expected, sizeof(expected)));
    memset(buf, 0xa5, sizeof(buf));
    CHECK(!pK32GetProcessMemoryInfo(NULL, buf + 1, 72));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE && buf[1] == 0xa5);
    CHECK(!pK32GetProcessMemoryInfo(self, buf + 1, 71));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && buf[1] == 0xa5);
    CHECK(pK32GetProcessMemoryInfo(self, buf + 1, 88));
    DWORD size;
    UINT64 peak, current;
    memcpy(&size, buf + 1, 4);
    memcpy(&peak, buf + 9, 8);
    memcpy(&current, buf + 17, 8);
    CHECK(size == 80 && current && peak >= current && buf[0] == 0xa5 && buf[81] == 0xa5);
    const BYTE *exe = (const BYTE *)GetModuleHandleW(NULL);
    CHECK(exe && ((const IMAGE_DOS_HEADER *)exe)->e_magic == IMAGE_DOS_SIGNATURE);
    const IMAGE_NT_HEADERS64 *nt = (const void *)(exe + ((const IMAGE_DOS_HEADER *)exe)->e_lfanew);
    DWORD version =
        MAKELONG(nt->OptionalHeader.MinorSubsystemVersion, nt->OptionalHeader.MajorSubsystemVersion);
    CHECK(version && pGetProcessVersion(0) == version);
    CHECK(pGetProcessVersion(GetCurrentProcessId()) == version);
    CHECK(!pGetProcessVersion(0xffffffff));
    DWORD flags = pGetProcessFlags(0);
    CHECK(flags == pGetProcessFlags(GetCurrentProcessId()));
    CHECK(!!(flags & 0x20) == (nt->OptionalHeader.Subsystem == IMAGE_SUBSYSTEM_WINDOWS_CUI));
    CHECK(!pGetProcessFlags(0xffffffff));
    DWORD sid;
    CHECK(pProcessIdToSessionId(GetCurrentProcessId(), &sid));
    CHECK(!pProcessIdToSessionId(0, &sid));
    return 0;
}

static int guest_environment(HMODULE kernel) {
    BIND(BOOL, SetEnvironmentVariableA, LPCSTR, LPCSTR);
    BIND(BOOL, SetEnvironmentVariableW, LPCWSTR, LPCWSTR);
    BIND(DWORD, GetEnvironmentVariableA, LPCSTR, LPSTR, DWORD);
    BIND(DWORD, ExpandEnvironmentStringsA, LPCSTR, LPSTR, DWORD);
    BIND(DWORD, GetEnvironmentVariableW, LPCWSTR, LPWSTR, DWORD);
    BYTE storage[10];
    memset(storage, 0x7e, sizeof(storage));
    CHECK(pSetEnvironmentVariableA("=Probe", "one"));
    CHECK(pGetEnvironmentVariableW(L"=probe", (void *)(storage + 1), 3) == 4);
    CHECK(storage[1] == 0x7e);
    CHECK(pGetEnvironmentVariableW(L"=probe", (void *)(storage + 1), 4) == 3);
    CHECK(storage[0] == 0x7e && storage[9] == 0x7e && !memcmp(storage + 1, L"one", 8));
    CHECK(pExpandEnvironmentStringsA("%=Probe%", NULL, 0) == 5);
    memset(storage, 0x7e, sizeof(storage));
    CHECK(pExpandEnvironmentStringsA("%=Probe%", (void *)(storage + 1), 4) == 5);
    CHECK(!storage[1] && storage[2] == 0x7e);
    CHECK(pExpandEnvironmentStringsA("%=Probe%", (void *)(storage + 1), 5) == 4);
    CHECK(!memcmp(storage + 1, "one", 4) && storage[5] == 0x7e);
    CHECK(pSetEnvironmentVariableW(L"=probe", L""));
    SetLastError(0x13371337);
    CHECK(!pGetEnvironmentVariableA("=PROBE", (void *)(storage + 1), 1));
    CHECK(GetLastError() == 0x13371337 && storage[1] == 0);
    CHECK(!pSetEnvironmentVariableA("bad=name", "bad"));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pSetEnvironmentVariableA("=probe", NULL));
    CHECK(!pGetEnvironmentVariableW(L"=Probe", NULL, 0));
    CHECK(GetLastError() == ERROR_ENVVAR_NOT_FOUND);
    return 0;
}

int main(void) {
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    CHECK(kernel && !appmodel(kernel) && !restart(kernel) && !binary_type(kernel));
    CHECK(!process_queries(kernel) && !guest_environment(kernel));
    puts("PASS process_model");
    return 0;
}
