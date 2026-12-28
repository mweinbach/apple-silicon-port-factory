// Current-process unnamed events and anonymous sections only.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(module, name, type, ...)                                           \
    type(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)

static DWORD read32(const void *p) {
    DWORD v;
    memcpy(&v, p, 4);
    return v;
}
static HANDLE readh(const void *p) {
    HANDLE v;
    memcpy(&v, p, 8);
    return v;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE kb = GetModuleHandleW(L"kernelbase.dll");
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(kb && nt);
    BIND(kb, CompareObjectHandles, BOOL, HANDLE, HANDLE);
    BIND(kb, DuplicateHandle, BOOL, HANDLE, HANDLE, HANDLE, HANDLE *, DWORD, BOOL, DWORD);
    BIND(kb, WaitForMultipleObjectsEx, DWORD, DWORD, const HANDLE *, BOOL, DWORD, BOOL);
    BIND(nt, NtDuplicateObject, DWORD, HANDLE, HANDLE, HANDLE, HANDLE *, DWORD, DWORD, DWORD);
    BIND(nt, NtWaitForMultipleObjects, DWORD, DWORD, const HANDLE *, DWORD, BYTE, const LONGLONG *);
    HANDLE self = GetCurrentProcess();
    HANDLE section = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4090, NULL);
    CHECK(section);
    HANDLE read, copy;
    CHECK(pNtDuplicateObject(self, section, self, &read, FILE_MAP_READ, 0, 0) == 0);
    CHECK(pCompareObjectHandles(read, section));
    CHECK(!pDuplicateHandle(self, read, self, &copy, FILE_MAP_WRITE, FALSE, 0));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pDuplicateHandle(self, read, self, &copy, FILE_MAP_WRITE, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(pCompareObjectHandles(copy, read));
    HANDLE denied = (HANDLE)(uintptr_t)0x123456;
    CHECK(pNtDuplicateObject(self, copy, self, &denied, FILE_MAP_WRITE, 0, 0) == 0xc0000022u);
    CHECK(!denied);
    BYTE *rw = MapViewOfFile(section, FILE_MAP_WRITE, 0, 0, 4096);
    BYTE *ro = MapViewOfFile(copy, FILE_MAP_READ, 0, 0, 4096);
    CHECK(rw && ro);
    rw[4089] = 0x41;
    CHECK(ro[4089] == 0x41);
    CHECK(MapViewOfFile(copy, FILE_MAP_WRITE, 0, 0, 4096) == NULL);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(UnmapViewOfFile(ro) && UnmapViewOfFile(rw));
    CHECK(CloseHandle(section) && CloseHandle(copy) && CloseHandle(read));

    BYTE *page = VirtualAlloc(NULL, 16384, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(page);
    memset(page, 0xd1, 16384);
    HANDLE ev = CreateEventW(NULL, FALSE, TRUE, NULL);
    CHECK(ev);
    CHECK(SetHandleInformation(ev, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT));
    HANDLE *a = (HANDLE *)(page + 1), *b = (HANDLE *)(page + 9), *bad = (HANDLE *)(page + 4092);
    DWORD *flags = (DWORD *)(page + 21);
    HANDLE group[3] = {self, GetCurrentThread(), ev};
    memcpy(page + 29, group, sizeof(group));
    LONGLONG timeout = 0;
    memcpy(page + 57, &timeout, sizeof(timeout));
    DWORD old;
    CHECK(VirtualProtect(page + 4096, 4096, PAGE_NOACCESS, &old));
    CHECK(pDuplicateHandle(self, ev, self, a, 0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(pNtDuplicateObject(self, ev, self, b, 0, 0, DUPLICATE_SAME_ACCESS) == 0);
    CHECK(GetHandleInformation(ev, flags));
    CHECK(!pDuplicateHandle(self, ev, self, bad, 0, FALSE, DUPLICATE_SAME_ACCESS));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(pNtDuplicateObject(self, ev, self, bad, 0, 0, DUPLICATE_SAME_ACCESS) == 0xc0000005u);
    CHECK(pWaitForMultipleObjectsEx(2, a, TRUE, 0, FALSE) == WAIT_FAILED);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(WaitForMultipleObjects(1, bad, FALSE, 0) == WAIT_FAILED);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(pNtWaitForMultipleObjects(2, a, 0, FALSE, &timeout) == 0xc000000du);
    CHECK(pNtWaitForMultipleObjects(1, bad, 1, FALSE, &timeout) == 0xc0000005u);
    CHECK(pNtWaitForMultipleObjects(3, (HANDLE *)(page + 29), 1, FALSE, (LONGLONG *)(page + 57)) == 2);
    CHECK(WaitForMultipleObjects(2, a, FALSE, 0) == WAIT_TIMEOUT);
    CHECK(SetEvent(ev));
    CHECK(WaitForMultipleObjects(3, (HANDLE *)(page + 29), FALSE, 0) == WAIT_OBJECT_0 + 2);
    CHECK(VirtualProtect(page + 4096, 4096, PAGE_READWRITE, &old));
    CHECK(read32(flags) == HANDLE_FLAG_INHERIT && old == PAGE_NOACCESS);
    CHECK(pCompareObjectHandles(readh(a), readh(b)));
    CHECK(page[0] == 0xd1 && page[17] == 0xd1 && page[25] == 0xd1);
    CHECK(page[4092] == 0xd1 && page[4095] == 0xd1 && page[4096] == 0xd1);
    CHECK(CloseHandle(readh(a)) && CloseHandle(readh(b)) && CloseHandle(ev));
    CHECK(VirtualFree(page, 0, MEM_RELEASE));
    puts("PASS kernel_grants");
    return 0;
}
