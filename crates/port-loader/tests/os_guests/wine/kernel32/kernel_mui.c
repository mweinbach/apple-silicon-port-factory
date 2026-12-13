// An image-local RC Config with main and satellite resource lists.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, type, name, ...)                                           \
    type(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)

__asm__(".section .rsrc$01,\"dr\"\n"
        ".p2align 2\n"
        ".globl mui_resource_tree\n"
        "mui_resource_tree:\n"
        ".long 0,0,0,1,0x80000058,0x80000018\n"
        ".long 0,0,0,0x10000,1,0x80000030\n"
        ".long 0,0,0,0x10000,0,0x48\n"
        ".rva mui_config_data\n"
        ".long 172,0,0\n"
        ".short 3,0x4d,0x55,0x49\n"
        ".section .rdata,\"dr\"\n"
        "mui_config_data:\n"
        ".long 0xfecdfecd,172,0x10000,0,1,0,0\n"
        ".byte 0x73\n"
        ".zero 15\n"
        ".byte 0x63\n"
        ".zero 39\n"
        ".long 132,10,142,4,146,10,156,4,0,0,160,12\n"
        ".short 0x4d,0x55,0x49,0,0\n"
        ".long 1\n"
        ".short 0x4d,0x55,0x49,0,0\n"
        ".long 6\n"
        ".short 0x65,0x6e,0x2d,0x55,0x53,0\n"
        ".text\n");
extern const unsigned char mui_resource_tree[];

static DWORD get32(const BYTE *p) {
    DWORD value;
    memcpy(&value, p, sizeof(value));
    return value;
}

static void set32(BYTE *p, DWORD value) {
    memcpy(p, &value, sizeof(value));
}

static int check_info(HMODULE k32) {
    BIND(k32, BOOL, GetFileMUIInfo, DWORD, LPCWSTR, void *, DWORD *);
    HRSRC item = FindResourceW(NULL, MAKEINTRESOURCEW(1), L"MUI");
    CHECK((const BYTE *)item == mui_resource_tree + 0x48);
    CHECK(SizeofResource(NULL, item) == 172);
    WCHAR path[1024];
    DWORD n = GetModuleFileNameW(NULL, path, 1024);
    CHECK(n && n < 1024);
    BYTE count[6] = {0xab, 0, 0, 0, 0, 0xab};
    DWORD *size = (DWORD *)&count[1];
    CHECK(!pGetFileMUIInfo(15, path, NULL, size));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && get32(count + 1) == 112);
    BYTE buffer[130];
    memset(buffer, 0xed, sizeof(buffer));
    BYTE *info = buffer + 1;
    set32(info, 112);
    set32(info + 4, 0);
    CHECK(!pGetFileMUIInfo(15, path, info, size));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && !get32(count + 1));
    set32(count + 1, 128);
    set32(info, 128);
    set32(info + 4, 1);
    CHECK(pGetFileMUIInfo(15, path, info, size));
    CHECK(get32(count + 1) == 128 && get32(info + 8) == 2);
    CHECK(info[12] == 'c' && info[28] == 's');
    CHECK(get32(info + 44) == 72 && !memcmp(info + 72, L"en-US", 12));
    CHECK(get32(info + 48) == 1 && get32(info + 52) == 84 && get32(info + 84) == 1);
    CHECK(get32(info + 56) == 88 && !memcmp(info + 88, L"MUI\0", 10));
    CHECK(get32(info + 60) == 1 && get32(info + 64) == 98 && get32(info + 98) == 6);
    CHECK(get32(info + 68) == 102 && !memcmp(info + 102, L"MUI\0", 10));
    CHECK(count[0] == 0xab && count[5] == 0xab && buffer[0] == 0xed && info[112] == 0xed);
    set32(count + 1, 0);
    CHECK(!pGetFileMUIInfo(0, L"missing-test-mui-file.dll", NULL, size));
    CHECK(GetLastError() == ERROR_FILE_NOT_FOUND);
    return 0;
}

static BOOL WINAPI language(LPCWSTR tag, LONG_PTR cookie) {
    if (tag && wcslen(tag) == 4 && (UINT64)cookie == UINT64_C(0x1234567887654321)) {
        SetLastError(0x7812);
    }
    return FALSE;
}

static int check_enumerators(HMODULE kb) {
    BIND(kb, BOOL, Internal_EnumUILanguages, BOOL(WINAPI *)(LPCWSTR, LONG_PTR), DWORD, LONG_PTR, BOOL);
    BIND(kb, BOOL, Internal_EnumLanguageGroupLocales, void *, DWORD, DWORD, LONG_PTR, BOOL);
    BIND(kb, BOOL, Internal_EnumSystemLanguageGroups, void *, DWORD, LONG_PTR, BOOL);
    BIND(kb, BOOL, Internal_EnumSystemCodePages, void *, DWORD, BOOL);
    CHECK(!pInternal_EnumSystemCodePages(NULL, 0, FALSE));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pInternal_EnumSystemLanguageGroups(NULL, 1, 0, TRUE));
    CHECK(!pInternal_EnumLanguageGroupLocales(NULL, 1, 0, 0, TRUE));
    SetLastError(0);
    CHECK(pInternal_EnumUILanguages(language, 0, 0x1234567887654321, TRUE));
    CHECK(GetLastError() == 0x7812);
    return 0;
}

static int check_pending(HMODULE k32) {
    BIND(k32, BOOL, GetThreadIOPendingFlag, HANDLE, BOOL *);
    HANDLE current = GetCurrentThread();
    BYTE out[6] = {0xfa, 0xff, 0xff, 0xff, 0xff, 0xfa};
    BOOL *pending = (BOOL *)(out + 1);
    CHECK(pGetThreadIOPendingFlag(current, pending) && get32(out + 1) == FALSE);
    CHECK(!pGetThreadIOPendingFlag(NULL, pending));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE && get32(out + 1) == FALSE);
    WCHAR pipe_name[128];
    swprintf(pipe_name, 128, L"\\\\.\\pipe\\mui-thread-io-%lu", GetCurrentProcessId());
    HANDLE pipe = CreateNamedPipeW(pipe_name, PIPE_ACCESS_INBOUND | FILE_FLAG_OVERLAPPED,
                                   PIPE_TYPE_BYTE | PIPE_WAIT, 1, 128, 128, 0, NULL);
    CHECK(pipe != INVALID_HANDLE_VALUE);
    OVERLAPPED ov = {0};
    ov.hEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ov.hEvent);
    CHECK(!ConnectNamedPipe(pipe, &ov) && GetLastError() == ERROR_IO_PENDING);
    CHECK(pGetThreadIOPendingFlag(current, pending) && get32(out + 1) == TRUE);
    CHECK(CancelIoEx(pipe, &ov));
    CHECK(WaitForSingleObject(ov.hEvent, 3000) == WAIT_OBJECT_0);
    CHECK(pGetThreadIOPendingFlag(current, pending) && get32(out + 1) == FALSE);
    CHECK(out[0] == 0xfa && out[5] == 0xfa);
    CHECK(CloseHandle(ov.hEvent) && CloseHandle(pipe));
    return 0;
}

int main(void) {
    HMODULE k32 = GetModuleHandleA("kernel32.dll"), kb = GetModuleHandleA("kernelbase.dll");
    CHECK(k32 && kb);
    CHECK(!check_info(k32));
    CHECK(!check_enumerators(kb));
    CHECK(!check_pending(k32));
    puts("PASS kernel_mui");
    return 0;
}
