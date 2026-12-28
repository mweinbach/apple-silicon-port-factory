#undef _WIN32_WINNT
#include "check.h"
#include <iphlpapi.h>

int main(void) {
    HMODULE dll = LoadLibraryW(L"iphlpapi.dll");
    CHECK(dll);
    __typeof__(&NhpAllocateAndGetInterfaceInfoFromStack) query =
        (void *)GetProcAddress(dll, "NhpAllocateAndGetInterfaceInfoFromStack");
    DWORD (WINAPI *to_luid)(const GUID *, ULONGLONG *) =
        (void *)GetProcAddress(dll, "ConvertInterfaceGuidToLuid");
    DWORD (WINAPI *to_index)(const ULONGLONG *, ULONG *) =
        (void *)GetProcAddress(dll, "ConvertInterfaceLuidToIndex");
    CHECK(query && to_luid && to_index);
    HANDLE heap = HeapCreate(0, 0, 0);
    CHECK(heap);
    IP_INTERFACE_NAME_INFO *rows = NULL;
    DWORD n = 0;
    CHECK(query(NULL, &n, TRUE, heap, 0) == ERROR_INVALID_PARAMETER);
    CHECK(query(&rows, &n, TRUE, heap, HEAP_ZERO_MEMORY) == NO_ERROR);
    CHECK(rows && n && sizeof(*rows) == 44);
    BOOL found = FALSE;
    for (DWORD i = 0; i < n; ++i) {
        CHECK(!i || rows[i - 1].Index < rows[i].Index);
        if (rows[i].MediaType == IF_TYPE_SOFTWARE_LOOPBACK) {
            ULONGLONG luid = 0;
            ULONG index = 0;
            CHECK(rows[i].AccessType == 1);
            CHECK(to_luid(&rows[i].InterfaceGuid, &luid) == NO_ERROR);
            CHECK(to_index(&luid, &index) == NO_ERROR && index == rows[i].Index);
            found = TRUE;
        }
    }
    CHECK(found && HeapFree(heap, 0, rows) && HeapDestroy(heap));
    puts("PASS next_ifnames");
    return 0;
}
