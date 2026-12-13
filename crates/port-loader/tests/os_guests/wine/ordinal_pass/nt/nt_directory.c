#undef _WIN32_WINNT
#include "check.h"
typedef struct { USHORT len, max; WCHAR *buf; } text;
typedef struct { ULONG len; HANDLE root; text *name; ULONG flags; void *security, *qos; } attrs;
typedef LONG (WINAPI *dir_t)(HANDLE *, ULONG, const attrs *);
typedef LONG (WINAPI *link_t)(HANDLE *, ULONG, const attrs *, const text *);
typedef LONG (WINAPI *target_t)(HANDLE, text *, ULONG *);
typedef LONG (WINAPI *list_t)(HANDLE, void *, ULONG, BYTE, BYTE, ULONG *, ULONG *);
typedef LONG (WINAPI *close_t)(HANDLE);
typedef LONG (WINAPI *make_debug_t)(HANDLE *, ULONG, void *, ULONG);
typedef LONG (WINAPI *poll_t)(HANDLE, BYTE, const LONGLONG *, void *);
typedef LONG (WINAPI *convert_t)(const void *, DEBUG_EVENT *);
#define GET(type, fn) type fn = (type)(void *)GetProcAddress(nt, #fn); CHECK(fn)
#define WTEXT(v) { sizeof(v) - 2, sizeof(v), (WCHAR *)(v) }

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    GET(dir_t, NtOpenDirectoryObject);
    GET(dir_t, NtCreateDirectoryObject);
    GET(link_t, NtCreateSymbolicLinkObject);
    GET(target_t, NtQuerySymbolicLinkObject);
    GET(list_t, NtQueryDirectoryObject);
    GET(close_t, NtClose);
    GET(make_debug_t, NtCreateDebugObject);
    GET(poll_t, NtWaitForDebugEvent);
    GET(convert_t, DbgUiConvertStateChangeStructure);
    text base = WTEXT(L"\\Sessions\\1\\BaseNamedObjects");
    text leaf = WTEXT(L"NtDirectoryFixture"), child = WTEXT(L"Child");
    attrs a = { sizeof(a), NULL, &base, 0x40, NULL, NULL };
    HANDLE root = NULL, dir = NULL, link = NULL, other = NULL;
    CHECK(!NtOpenDirectoryObject(&root, 0xf000f, &a) && root);
    a.root = root;
    a.name = &leaf;
    CHECK(!NtCreateDirectoryObject(&dir, 0xf000f, &a) && dir);
    CHECK((ULONG)NtCreateDirectoryObject(&other, 1, &a) == 0xc0000035 && !other);
    a.root = dir;
    a.name = &child;
    CHECK(!NtCreateSymbolicLinkObject(&link, 1, &a, &base));
    BYTE data[202];
    memset(data, 0xcc, sizeof(data));
    ULONG index = 17, bytes = 0;
    CHECK((ULONG)NtQueryDirectoryObject(dir, data + 1, 0, 1, 1, &index, &bytes) == 0xc0000023);
    CHECK(index == 17 && bytes == 102 && data[1] == 0xcc);
    CHECK(!NtQueryDirectoryObject(dir, data + 1, 102, 1, 1, &index, &bytes));
    CHECK(index == 1 && data[0] == 0xcc && data[103] == 0xcc);
    text name;
    memcpy(&name, data + 1, sizeof(name));
    CHECK((BYTE *)name.buf == data + 65 && name.len == child.len);
    CHECK(!memcmp(name.buf, child.buf, child.max));
    name.len = 0xeeee;
    CHECK((ULONG)NtQuerySymbolicLinkObject(link, &name, &bytes) == 0xc0000023);
    CHECK(bytes == base.max && name.len == 0xeeee);
    name.max = (USHORT)bytes;
    CHECK(!NtQuerySymbolicLinkObject(link, &name, &bytes));
    CHECK(name.len == base.len && !memcmp(name.buf, base.buf, base.max));
    CHECK(!NtClose(link) && !NtClose(dir) && !NtClose(root));
    CHECK(!NtCreateDebugObject(&other, 0x1f000f, NULL, 0));
    LONGLONG zero = 0;
    memset(data, 0, sizeof(data));
    CHECK(NtWaitForDebugEvent(other, 0, &zero, data + 1) == 0x102);
    CHECK(!NtClose(other));
    DEBUG_EVENT event;
    data[1] = 5;
    data[9] = 2;
    data[17] = 3;
    data[25] = 7;
    CHECK(!DbgUiConvertStateChangeStructure(data + 1, &event));
    CHECK(event.dwDebugEventCode == EXIT_PROCESS_DEBUG_EVENT);
    CHECK(event.dwProcessId == 2 && event.dwThreadId == 3 && event.u.ExitProcess.dwExitCode == 7);
    puts("PASS nt_directory");
    return 0;
}
