// Runtime binding checks. All records use the Win64 SDK layout.
#undef _WIN32_WINNT
#include "check.h"

#define BIND(ret, name, ...)                                                   \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(kernel, #name); \
    CHECK(p##name != NULL)

static int context_records(HMODULE kernel) {
    BIND(BOOL, InitializeContext, PVOID, DWORD, PCONTEXT *, PDWORD);
    BIND(BOOL, InitializeContext2, PVOID, DWORD, PCONTEXT *, PDWORD, DWORD64);
    BIND(BOOL, CopyContext, PCONTEXT, DWORD, PCONTEXT);
    BIND(PVOID, LocateXStateFeature, PCONTEXT, DWORD, PDWORD);
    BIND(BOOL, SetXStateFeaturesMask, PCONTEXT, DWORD64);
    BIND(BOOL, GetXStateFeaturesMask, PCONTEXT, DWORD64 *);
    BIND(DWORD64, GetEnabledXStateFeatures, void);
    const DWORD flags = CONTEXT_INTEGER | CONTEXT_XSTATE;
    CHECK((pGetEnabledXStateFeatures() & XSTATE_MASK_AVX) != 0);
    DWORD required = 0;
    CHECK(!pInitializeContext(NULL, flags, NULL, &required));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    CHECK(required >= sizeof(CONTEXT) + 320 && required < 2048);
    BYTE buf[2049], second[2049];
    memset(buf, 0x55, sizeof(buf));
    PCONTEXT source = NULL, target = NULL;
    DWORD size = required - 1;
    CHECK(!pInitializeContext(buf + 1, flags, &source, &size));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && !source && size == required);
    CHECK(pInitializeContext(buf + 1, flags, &source, &size));
    CHECK(source && !((uintptr_t)source & 15) && source->ContextFlags == flags);
    CHECK(buf[0] == 0x55 && buf[1 + required] == 0x55);
    DWORD64 mask = 0x55;
    CHECK(pGetXStateFeaturesMask(source, &mask) && mask == 0);
    CHECK(pSetXStateFeaturesMask(source, XSTATE_MASK_AVX));
    CHECK(pGetXStateFeaturesMask(source, &mask) && mask == XSTATE_MASK_AVX);
    DWORD n = 0;
    BYTE *ymmh = pLocateXStateFeature(source, XSTATE_AVX, &n);
    CHECK(ymmh && n == 256 && !((uintptr_t)ymmh & 63));
    CHECK(pLocateXStateFeature(source, XSTATE_LEGACY_SSE, &n) == &source->Xmm0 && n == 256);
    memset(ymmh, 0x39, 256);
    source->Rax = 0x123456789abcdef0ULL;
    source->Rip = 0xdeadbeef;
    size = 2048;
    CHECK(pInitializeContext(second + 1, CONTEXT_INTEGER, &target, &size));
    CHECK(!pCopyContext(target, flags, source) && GetLastError() == ERROR_MORE_DATA);
    // Fifth argument crosses the Win64 register/stack boundary.
    size = 2048;
    CHECK(pInitializeContext2(second + 1, flags, &target, &size, 0));
    CHECK(!pLocateXStateFeature(target, XSTATE_AVX, &n) && n == 256);
    size = 2048;
    CHECK(pInitializeContext2(second + 1, flags, &target, &size, XSTATE_MASK_AVX));
    target->Rip = 0xcafe;
    CHECK(pCopyContext(target, CONTEXT_ALL | CONTEXT_XSTATE, source));
    CHECK(target->Rax == source->Rax && target->Rip == 0xcafe);
    BYTE *copy = pLocateXStateFeature(target, XSTATE_AVX, &n);
    CHECK(copy && n == 256 && !memcmp(copy, ymmh, n));
    CHECK(pGetXStateFeaturesMask(target, &mask) && mask == XSTATE_MASK_AVX);
    return 0;
}

static int pointer_ranges(HMODULE kernel) {
    BIND(BOOL, PrefetchVirtualMemory, HANDLE, ULONG_PTR, PWIN32_MEMORY_RANGE_ENTRY, ULONG);
    BIND(BOOL, IsBadCodePtr, FARPROC);
    BIND(BOOL, IsBadHugeReadPtr, LPCVOID, UINT_PTR);
    BIND(BOOL, IsBadHugeWritePtr, LPVOID, UINT_PTR);
    BIND(BOOL, IsBadStringPtrA, LPCSTR, UINT_PTR);
    BIND(BOOL, IsBadStringPtrW, LPCWSTR, UINT_PTR);
    BYTE *data = VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(data);
    BYTE *edge = data + 0x4000;
    memset(data, 'x', 0x4000);
    edge[-9] = 0;
    edge[-8] = 0;
    DWORD old = 0;
    CHECK(VirtualProtect(edge, 0x4000, PAGE_NOACCESS, &old));
    HANDLE proc = GetCurrentProcess();
    WIN32_MEMORY_RANGE_ENTRY entries[2] = {{data + 3, 0x4000}, {NULL, 0}};
    CHECK(!pPrefetchVirtualMemory(proc, 0, NULL, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pPrefetchVirtualMemory(proc, 1, NULL, 0) && GetLastError() == ERROR_NOACCESS);
    CHECK(!pPrefetchVirtualMemory(proc, 2, entries, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pPrefetchVirtualMemory(proc, 1, entries, 1) && GetLastError() == ERROR_INVALID_PARAMETER);
    entries[1].NumberOfBytes = 4096;
    SetLastError(0x5432);
    CHECK(pPrefetchVirtualMemory(proc, 2, entries, 0) && GetLastError() == 0x5432);
    CHECK(data[3] == 'x');

    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    LONG(WINAPI * set_vm)(HANDLE, ULONG, ULONG_PTR, PWIN32_MEMORY_RANGE_ENTRY, PVOID, ULONG) =
        (void *)GetProcAddress(nt, "NtSetInformationVirtualMemory");
    CHECK(set_vm);
    ULONG advice = 0;
    CHECK(set_vm(proc, 0, 1, entries, NULL, 0) == (LONG)0xc00000f3u);
    CHECK(set_vm(proc, 0, 1, entries, &advice, 2) == (LONG)0xc00000f4u);
    CHECK(set_vm(proc, 0, 0, NULL, &advice, 4) == (LONG)0xc00000f1u);
    CHECK(set_vm(proc, 0, 1, NULL, &advice, 4) == (LONG)0xc0000005u);
    entries[1].NumberOfBytes = 0;
    CHECK(set_vm(proc, 0, 2, entries, &advice, 4) == (LONG)0xc00000f2u);
    entries[1].NumberOfBytes = 4096;
    CHECK(set_vm(proc, 0, 2, entries, &advice, 4) == 0);

    LONG(WINAPI * query_vm)(HANDLE, LPCVOID, ULONG, PVOID, SIZE_T, PSIZE_T) =
        (void *)GetProcAddress(nt, "NtQueryVirtualMemory");
    CHECK(query_vm);
    SIZE_T returned = 0xdead;
    BYTE raw[50];
    SIZE_T info[6];
    memset(raw, 0xab, sizeof(raw));
    CHECK(query_vm(proc, data + 5, 3, raw + 1, 23, &returned) == (LONG)0xc0000004u);
    CHECK(returned == 0xdead && raw[1] == 0xab);
    CHECK(query_vm(proc, data + 5, 3, raw + 1, 24, &returned) == 0);
    CHECK(returned == 48 && raw[0] == 0xab && raw[25] == 0xab);
    CHECK(query_vm(proc, data + 5, 3, raw + 1, 48, &returned) == 0);
    memcpy(info, raw + 1, sizeof(info));
    CHECK(returned == 48 && raw[49] == 0xab);
    CHECK(info[0] == (SIZE_T)data && (DWORD)info[1] == PAGE_READWRITE);
    CHECK(info[2] >= 0x8000 && info[3] == 0x8000);
    CHECK(query_vm(proc, edge, 6, info, sizeof(info), &returned) == 0);
    CHECK(returned == 24 && !info[0] && !info[1] && !info[2]);

    const IMAGE_DOS_HEADER *dos = (const IMAGE_DOS_HEADER *)nt;
    CHECK(dos->e_magic == IMAGE_DOS_SIGNATURE);
    const IMAGE_NT_HEADERS64 *header = (const IMAGE_NT_HEADERS64 *)((const BYTE *)nt + dos->e_lfanew);
    CHECK(header->Signature == IMAGE_NT_SIGNATURE);
    CHECK(query_vm(proc, (const BYTE *)nt + 7, 6, info, sizeof(info), &returned) == 0);
    CHECK(returned == 24 && info[0] == (SIZE_T)nt && info[1] == header->OptionalHeader.SizeOfImage);
    CHECK((info[2] & 3) == 0);

    CHECK(!pIsBadCodePtr((FARPROC)data) && pIsBadCodePtr((FARPROC)edge));
    CHECK(!pIsBadHugeReadPtr(data, 0x4000) && pIsBadHugeReadPtr(data, 0x4001));
    CHECK(!pIsBadHugeWritePtr(data, 0x4000) && pIsBadHugeWritePtr(data, 0x4001));
    CHECK(!pIsBadStringPtrA((LPCSTR)data, UINTPTR_MAX));
    CHECK(!pIsBadStringPtrW((LPCWSTR)(data + 1), UINTPTR_MAX));
    CHECK(!pIsBadStringPtrA((LPCSTR)(edge - 3), 3) && pIsBadStringPtrA((LPCSTR)(edge - 3), 4));
    CHECK(!pIsBadStringPtrW((LPCWSTR)(edge - 3), 1) && pIsBadStringPtrW((LPCWSTR)(edge - 3), 2));
    CHECK(VirtualFree(data, 0, MEM_RELEASE));
    return 0;
}

static int memory_events_and_heaps(HMODULE kernel) {
    BIND(BOOL, QueryMemoryResourceNotification, HANDLE, PBOOL);
    BIND(BOOL, HeapSummary, HANDLE, DWORD, LPHEAP_SUMMARY);
    HANDLE event = CreateEventW(NULL, FALSE, TRUE, NULL);
    BOOL signaled = -1;
    CHECK(event);
    CHECK(pQueryMemoryResourceNotification(event, &signaled) && signaled == TRUE);
    CHECK(pQueryMemoryResourceNotification(event, &signaled) && signaled == FALSE);
    CHECK(CloseHandle(event));
    CHECK(!pQueryMemoryResourceNotification(NULL, &signaled) && GetLastError() == ERROR_INVALID_PARAMETER);

    HANDLE heap = HeapCreate(0, 0, 0);
    CHECK(heap);
    void *a = HeapAlloc(heap, 0, 111), *b = HeapAlloc(heap, 0, 222);
    CHECK(a && b);
    HEAP_SUMMARY summary = {0};
    CHECK(!pHeapSummary(heap, 0, &summary) && GetLastError() == ERROR_INVALID_PARAMETER);
    summary.cb = sizeof(summary);
    CHECK(pHeapSummary(heap, 0, &summary));
    CHECK(summary.cbAllocated == 333 && summary.cbCommitted >= summary.cbAllocated);
    CHECK(summary.cbReserved >= summary.cbCommitted);
    CHECK(HeapFree(heap, 0, b));
    CHECK(pHeapSummary(heap, 0, &summary) && summary.cbAllocated == 111);
    CHECK(HeapDestroy(heap));
    return 0;
}

static int local_heap_info(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    BOOLEAN(WINAPI * get_info)(HANDLE, ULONG, PVOID, PVOID *, ULONG *) =
        (void *)GetProcAddress(ntdll, "RtlGetUserInfoHeap");
    BOOLEAN(WINAPI * set_value)(HANDLE, ULONG, PVOID, PVOID) =
        (void *)GetProcAddress(ntdll, "RtlSetUserValueHeap");
    CHECK(get_info && set_value);

    HANDLE process = GetProcessHeap();
    HGLOBAL ptr = GlobalAlloc(GPTR, 32);
    PVOID value = NULL;
    ULONG flags = 0;
    CHECK(ptr);
    CHECK(get_info(process, 0, ptr, &value, &flags) && value == ptr && flags == 0x200);
    HGLOBAL block = GlobalReAlloc(ptr, 0, GMEM_MODIFY | GMEM_MOVEABLE);
    CHECK(block && block != ptr && GlobalHandle(ptr) == block);
    CHECK(get_info(process, 0, ptr, &value, &flags) && value == block && flags == 0x200);
    CHECK(set_value(process, 0, ptr, (PVOID)(uintptr_t)0x1234));
    CHECK(GlobalHandle(ptr) == (HGLOBAL)(uintptr_t)0x1234);
    CHECK(GlobalLock(block) == ptr);
    CHECK(!GlobalUnlock(block) && GetLastError() == ERROR_SUCCESS);
    CHECK(GlobalReAlloc(block, 91, GHND) == block);
    BYTE *data = GlobalLock(block);
    CHECK(data && data[90] == 0 && GlobalHandle(data) == block);
    CHECK(get_info(process, 0, data, &value, &flags) && value == block && flags == 0x200);
    CHECK(!GlobalUnlock(block) && GetLastError() == ERROR_SUCCESS);
    CHECK(GlobalReAlloc(block, 0, GMEM_MOVEABLE) == block && GlobalSize(block) == 0);
    CHECK(GlobalReAlloc(block, 23, GHND) == block);
    data = GlobalLock(block);
    CHECK(data && GlobalHandle(data) == block);
    CHECK(get_info(process, 0, data, &value, &flags) && value == block && flags == 0x200);
    CHECK(!GlobalUnlock(block) && GetLastError() == ERROR_SUCCESS);
    CHECK(GlobalFree(block) == NULL);
    return 0;
}

static int checked_watch_and_flush(HMODULE kernel) {
    BIND(UINT, GetWriteWatch, DWORD, LPVOID, SIZE_T, LPVOID *, ULONG_PTR *, ULONG *);
    BIND(UINT, ResetWriteWatch, LPVOID, SIZE_T);
    BIND(BOOL, FlushViewOfFile, LPCVOID, SIZE_T);
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    LONG(WINAPI * get)(HANDLE, ULONG, PVOID, SIZE_T, PVOID *, ULONG_PTR *, ULONG *) =
        (void *)GetProcAddress(nt, "NtGetWriteWatch");
    LONG(WINAPI * reset)(HANDLE, PVOID, SIZE_T) = (void *)GetProcAddress(nt, "NtResetWriteWatch");
    LONG(WINAPI * flush)(HANDLE, LPCVOID *, PSIZE_T, PVOID) =
        (void *)GetProcAddress(nt, "NtFlushVirtualMemory");
    CHECK(get && reset && flush);

    HANDLE proc = GetCurrentProcess();
    const SIZE_T length = 0x8000;
    BYTE *data = VirtualAlloc(NULL, length, MEM_COMMIT | MEM_RESERVE | MEM_WRITE_WATCH, PAGE_READWRITE);
    CHECK(data);
    PVOID pages[2] = {NULL, NULL};
    ULONG_PTR count = 0;
    ULONG granularity = 0;
    CHECK(pGetWriteWatch(0, data, length, pages, &count, &granularity) == ~0u);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(get(proc, 0, data, length, pages, NULL, &granularity) == (LONG)0xc0000005u);
    CHECK(reset(proc, data, 0) == (LONG)0xc000000du);
    count = 2;
    // An unaligned scalar returned into a clean watched page is itself a write.
    CHECK(!pGetWriteWatch(0, data, length, pages, &count, (ULONG *)(data + 1)));
    CHECK(!count);
    ULONG observed;
    memcpy(&observed, data + 1, sizeof(observed));
    CHECK(observed >= 0x1000 && observed <= length);
    count = 2;
    SetLastError(0x4321);
    CHECK(get(proc, 0, data, length, pages, &count, &granularity) == 0);
    CHECK(GetLastError() == 0x4321 && count == 1 && pages[0] == data && granularity == observed);
    CHECK(reset(proc, data, length) == 0);
    CHECK(!pGetWriteWatch(0, data, length, pages, &count, &granularity) && count == 0);
    CHECK(!pResetWriteWatch(data, length));
    CHECK(VirtualFree(data, 0, MEM_RELEASE));

    HANDLE mapping = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, (DWORD)length, NULL);
    CHECK(mapping);
    BYTE *view = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, 0);
    CHECK(view);
    view[0x4000] = 0x39;
    CHECK(pFlushViewOfFile(view + 0x3fff, 2));
    LPCVOID at = view + 0x4003;
    SIZE_T size = 0;
    CHECK(flush(proc, &at, &size, NULL) == 0 && at == view + 0x4000 && size == length);
    CHECK(flush(proc, &at, &size, NULL) == (LONG)0xc000000du);
    CHECK(!pFlushViewOfFile(view + 1, SIZE_MAX) && GetLastError() == ERROR_INVALID_PARAMETER);
    BYTE *copy = MapViewOfFile(mapping, FILE_MAP_COPY, 0, 0, 0);
    CHECK(copy && copy[0x4000] == 0x39);
    DWORD old = 0xabcd;
    CHECK(VirtualProtect(copy, length, PAGE_READONLY, &old) && old == PAGE_WRITECOPY);
    CHECK(VirtualProtect(copy, length, PAGE_WRITECOPY, &old) && old == PAGE_READONLY);
    copy[0x4000] = 0x34;
    CHECK(pFlushViewOfFile(copy, 0) && view[0x4000] == 0x39);
    CHECK(UnmapViewOfFile(copy) && UnmapViewOfFile(view));
    CHECK(CloseHandle(mapping));
    return 0;
}

static int discard_and_short_sections(HMODULE kernel) {
    BIND(DWORD, DiscardVirtualMemory, PVOID, SIZE_T);
    const SIZE_T len = 0x4000;
    BYTE *view = VirtualAlloc(NULL, 3 * len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(view);
    BYTE *middle = view + len;
    view[0] = 0x37;
    view[2 * len] = 0x98;
    DWORD previous = 0x9876;
    CHECK(!VirtualAlloc(NULL, len, MEM_RESERVE | MEM_COMMIT, PAGE_WRITECOPY));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!VirtualAlloc(middle, len, MEM_COMMIT, PAGE_EXECUTE_WRITECOPY));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!VirtualProtect(middle, len, PAGE_WRITECOPY, &previous));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && previous == 0x9876);
    CHECK(!VirtualProtect(middle, len, PAGE_READONLY, (DWORD *)(middle + 1)));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualProtect(middle, len, PAGE_READONLY, &previous) && previous == PAGE_READWRITE);
    CHECK(pDiscardVirtualMemory(view, 2 * len) == ERROR_INVALID_PARAMETER);
    CHECK(pDiscardVirtualMemory(view + 1, len) == ERROR_INVALID_PARAMETER);
    CHECK(pDiscardVirtualMemory(middle, 3 * len) == ERROR_INVALID_ADDRESS);
    CHECK(VirtualProtect(middle, len, PAGE_READWRITE, &previous));
    SetLastError(0x4567);
    CHECK(!pDiscardVirtualMemory(middle, len));
    CHECK(GetLastError() == 0x4567 && view[0] == 0x37 && view[2 * len] == 0x98);
    MEMORY_BASIC_INFORMATION info;
    CHECK(VirtualQuery(middle, &info, sizeof(info)) == sizeof(info));
    CHECK(info.State == MEM_COMMIT && info.Protect == PAGE_READWRITE);
    CHECK(VirtualFree(view, 0, MEM_RELEASE));

    HANDLE section = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4090, NULL);
    CHECK(section);
    view = MapViewOfFile(section, FILE_MAP_READ, 0, 0, 0);
    CHECK(view);
    CHECK(VirtualQuery(view + 4089, &info, sizeof(info)) == sizeof(info));
    CHECK(info.RegionSize == 4096 && info.Type == MEM_MAPPED && info.Protect == PAGE_READONLY);
    previous = 0x9876;
    CHECK(!VirtualProtect(view, 4096, PAGE_READWRITE, &previous));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && previous == 0x9876);
    CHECK(VirtualAlloc(view, 4096, MEM_RESET, PAGE_NOACCESS) == view);
    CHECK(UnmapViewOfFile(view) && CloseHandle(section));
    return 0;
}

static int bounded_allocations_and_decommit(void) {
    HMODULE kernel = GetModuleHandleW(L"kernelbase.dll");
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(kernel && nt);
    BIND(LPVOID, VirtualAlloc2, HANDLE, LPVOID, SIZE_T, DWORD, DWORD, LPVOID, ULONG);
    LONG(WINAPI * allocate)(HANDLE, PVOID *, SIZE_T *, ULONG, ULONG, PVOID, ULONG) =
        (void *)GetProcAddress(nt, "NtAllocateVirtualMemoryEx");
    LONG(WINAPI * release)(HANDLE, PVOID *, SIZE_T *, ULONG) =
        (void *)GetProcAddress(nt, "NtFreeVirtualMemory");
    CHECK(allocate && release);
    HANDLE proc = GetCurrentProcess();
    const SIZE_T g = 0x10000, page = 0x1000;
    const ULONG flags = MEM_RESERVE | MEM_COMMIT;
    BYTE *arena = VirtualAlloc(NULL, 4 * g, flags, PAGE_READWRITE);
    CHECK(arena);
    arena[0] = 0x31;
    arena[3 * g] = 0x98;
    PVOID at = arena + g;
    SIZE_T size = 2 * g;
    CHECK(!release(proc, &at, &size, MEM_RELEASE));
    CHECK(at == arena + g && size == 2 * g);
    SIZE_T requirements[3] = {(SIZE_T)arena + g, (SIZE_T)arena + 2 * g + page - 1, g};
    ULONGLONG parameter[2] = {1, (ULONGLONG)requirements};
    BYTE unaligned[17];
    memcpy(unaligned + 1, parameter, 16);
    at = NULL;
    size = page;
    CHECK(!allocate(proc, &at, &size, flags | MEM_TOP_DOWN, PAGE_READWRITE, unaligned + 1, 1));
    CHECK(at == arena + 2 * g && size == page);
    BYTE *low = pVirtualAlloc2(NULL, NULL, page, flags, PAGE_READWRITE, unaligned + 1, 1);
    CHECK(low == arena + g);
    low[0] = 0x27;
    CHECK(!pVirtualAlloc2(NULL, NULL, page, flags, PAGE_READWRITE, unaligned + 1, 1));
    CHECK(GetLastError() == ERROR_NOT_ENOUGH_MEMORY && low[0] == 0x27);
    CHECK(!pVirtualAlloc2(NULL, low, page, MEM_COMMIT, PAGE_READONLY, unaligned + 1, 1));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    memcpy(low + 1, &low, sizeof(low));
    size = 0;
    CHECK(release(proc, (PVOID *)(low + 1), &size, MEM_RELEASE) == (LONG)0xc0000005u);
    CHECK(low[0] == 0x27 && size == 0);
    CHECK(VirtualFree(low, 0, MEM_RELEASE));
    CHECK(VirtualFree(at, 0, MEM_RELEASE));
    CHECK(arena[0] == 0x31 && arena[3 * g] == 0x98);

    DWORD old = 0;
    memset(arena, 0x35, 8 * page);
    CHECK(VirtualProtect(arena + page, page, PAGE_NOACCESS, &old));
    CHECK(VirtualProtect(arena + 7 * page, page, PAGE_NOACCESS, &old));
    parameter[1] = (ULONGLONG)(arena + page - 1);
    CHECK(!pVirtualAlloc2(NULL, NULL, page, flags, PAGE_READWRITE, parameter, 1));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(VirtualFree(arena + 2 * page, 4 * page, MEM_DECOMMIT));
    CHECK(VirtualAlloc(arena + 2 * page, 4 * page, MEM_COMMIT, PAGE_READWRITE) == arena + 2 * page);
    CHECK(VirtualProtect(arena + page, page, PAGE_READWRITE, &old) && old == PAGE_NOACCESS);
    CHECK(VirtualProtect(arena + 7 * page, page, PAGE_READWRITE, &old) && old == PAGE_NOACCESS);
    CHECK(arena[0] == 0x35 && arena[6 * page] == 0x35);
    CHECK(arena[2 * page] == 0 && arena[6 * page - 1] == 0);
    CHECK(VirtualFree(arena + 3 * g, 0, MEM_RELEASE));
    CHECK(VirtualFree(arena, 0, MEM_RELEASE));
    return 0;
}

int main(void) {
    HMODULE kernel = GetModuleHandleW(L"kernel32.dll");
    CHECK(kernel);
    CHECK(context_records(kernel) == 0);
    CHECK(pointer_ranges(kernel) == 0);
    CHECK(memory_events_and_heaps(kernel) == 0);
    CHECK(local_heap_info() == 0);
    CHECK(checked_watch_and_flush(kernel) == 0);
    CHECK(discard_and_short_sections(kernel) == 0);
    CHECK(bounded_allocations_and_decommit() == 0);
    puts("PASS memory_context");
    return 0;
}
