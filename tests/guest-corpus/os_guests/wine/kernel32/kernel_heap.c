// Current-process, caller-owned Toolhelp snapshot and private heap walks.
#undef _WIN32_WINNT
#include "check.h"
#include <tlhelp32.h>

#define BIND(module, type, name, ...)                                           \
    type(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)

int main(void) {
    _Static_assert(sizeof(HEAPLIST32) == 32 && sizeof(HEAPENTRY32) == 56, "Win64");
    HMODULE k = GetModuleHandleW(L"kernel32.dll");
    CHECK(k != NULL);
    BIND(k, BOOL, Heap32First, LPHEAPENTRY32, DWORD, ULONG_PTR);
    BIND(k, BOOL, Heap32Next, LPHEAPENTRY32);
    BIND(k, BOOL, Heap32ListFirst, HANDLE, LPHEAPLIST32);
    BIND(k, BOOL, Heap32ListNext, HANDLE, LPHEAPLIST32);

    DWORD pid = GetCurrentProcessId(), flags = 0;
    HANDLE heap = HeapCreate(0, 0, 0);
    CHECK(heap != NULL);
    HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPHEAPLIST | TH32CS_INHERIT | TH32CS_SNAPPROCESS, pid);
    CHECK(snap != INVALID_HANDLE_VALUE && snap != NULL);
    CHECK(GetHandleInformation(snap, &flags) && (flags & HANDLE_FLAG_INHERIT));
    HANDLE alias = NULL;
    CHECK(DuplicateHandle(GetCurrentProcess(), snap, GetCurrentProcess(), &alias, 0, FALSE,
                          DUPLICATE_SAME_ACCESS));
    HANDLE later = HeapCreate(0, 0, 0);
    CHECK(later != NULL);
    HEAPLIST32 list;
    BYTE raw[sizeof(list) + 2];
    LPHEAPLIST32 packed = (LPHEAPLIST32)(raw + 1);
    memset(raw, 0xb7, sizeof(raw));
    list.dwSize = sizeof(list) - 1;
    memcpy(raw + 1, &list, sizeof(list.dwSize));
    CHECK(!pHeap32ListFirst(snap, packed) && GetLastError() == ERROR_BAD_LENGTH);
    CHECK(raw[9] == 0xb7);
    list.dwSize = sizeof(list);
    memcpy(raw + 1, &list, sizeof(list.dwSize));
    CHECK(pHeap32ListFirst(snap, packed));
    memcpy(&list, raw + 1, sizeof(list));
    CHECK(list.dwFlags == HF32_DEFAULT && list.th32ProcessID == pid);
    CHECK((HANDLE)list.th32HeapID == GetProcessHeap());
    PROCESSENTRY32W self = {0};
    self.dwSize = sizeof(self);
    CHECK(Process32FirstW(alias, &self) && self.th32ProcessID == pid);
    CHECK(self.szExeFile[0] != 0);
    DWORD hit = 0;
    while (pHeap32ListNext(alias, packed)) {
        memcpy(&list, raw + 1, sizeof(list));
        CHECK(list.dwFlags == 0 && list.th32ProcessID == pid);
        CHECK((HANDLE)list.th32HeapID != later);
        hit += (HANDLE)list.th32HeapID == heap;
    }
    CHECK(GetLastError() == ERROR_NO_MORE_FILES && hit == 1);
    CHECK(!pHeap32ListNext(snap, packed) && GetLastError() == ERROR_NO_MORE_FILES);
    CHECK(raw[0] == 0xb7 && raw[sizeof(raw) - 1] == 0xb7);
    CHECK(CloseHandle(alias) && CloseHandle(snap) && HeapDestroy(later));

    HEAPENTRY32 entry = {0};
    BYTE walk[sizeof(entry) + 2];
    LPHEAPENTRY32 cursor = (LPHEAPENTRY32)(walk + 1);
    memset(walk, 0xce, sizeof(walk));
    entry.dwSize = sizeof(entry);
    memcpy(walk + 1, &entry, sizeof(entry.dwSize));
    CHECK(!pHeap32First(cursor, pid, (ULONG_PTR)heap));
    CHECK(GetLastError() == ERROR_NO_MORE_FILES);
    CHECK(!pHeap32First(cursor, pid, (ULONG_PTR)GetProcessHeap()));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    void *a = HeapAlloc(heap, 0, 17), *b = HeapAlloc(heap, 0, 73);
    CHECK(a && b && a != b);
    hit = 0;
    CHECK(pHeap32First(cursor, pid, (ULONG_PTR)heap));
    do {
        memcpy(&entry, walk + 1, sizeof(entry));
        CHECK(entry.th32ProcessID == pid && (HANDLE)entry.th32HeapID == heap);
        CHECK(entry.dwFlags == LF32_FIXED && !entry.dwLockCount);
        CHECK(entry.hHandle == (HANDLE)entry.dwAddress);
        if (entry.hHandle == a && entry.dwBlockSize == 17)
            hit |= 1;
        else if (entry.hHandle == b && entry.dwBlockSize == 73)
            hit |= 2;
        else
            CHECK(0);
    } while (pHeap32Next(cursor));
    CHECK(GetLastError() == ERROR_NO_MORE_FILES && hit == 3);
    CHECK(walk[0] == 0xce && walk[sizeof(walk) - 1] == 0xce);
    CHECK(HeapFree(heap, 0, a) && HeapFree(heap, 0, b));
    CHECK(!pHeap32Next(cursor) && GetLastError() == ERROR_INVALID_DATA);
    CHECK(HeapDestroy(heap));
    CHECK(!pHeap32First(cursor, pid, (ULONG_PTR)heap));
    CHECK(GetLastError() == ERROR_NO_MORE_FILES);
    puts("PASS kernel_heap");
    return 0;
}
