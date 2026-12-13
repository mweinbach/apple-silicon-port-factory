// Read-only guest checks for kernel32 and KernelBase memory notifications.
#undef _WIN32_WINNT
#include "check.h"

typedef HANDLE(WINAPI *create_fn)(MEMORY_RESOURCE_NOTIFICATION_TYPE);
typedef BOOL(WINAPI *query_fn)(HANDLE, PBOOL);

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE base = LoadLibraryW(L"kernelbase.dll");
    CHECK(k32 && base);
    create_fn create = (create_fn)GetProcAddress(k32, "CreateMemoryResourceNotification");
    query_fn query = (query_fn)GetProcAddress(base, "QueryMemoryResourceNotification");
    CHECK(create && query);
    create_fn base_create = (create_fn)GetProcAddress(base, "CreateMemoryResourceNotification");
    query_fn k32_query = (query_fn)GetProcAddress(k32, "QueryMemoryResourceNotification");
    CHECK(base_create && k32_query);

    CHECK(!create((MEMORY_RESOURCE_NOTIFICATION_TYPE)2));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!create((MEMORY_RESOURCE_NOTIFICATION_TYPE)-1));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    HANDLE pair[2] = {create(LowMemoryResourceNotification), base_create(HighMemoryResourceNotification)};
    CHECK(pair[0] && pair[1] && pair[0] != pair[1]);
    CHECK(WaitForMultipleObjects(2, pair, TRUE, 0) == WAIT_TIMEOUT);
    for (int i = 0; i != 2; ++i) {
        HANDLE duplicate = NULL;
        CHECK(DuplicateHandle(GetCurrentProcess(), pair[i], GetCurrentProcess(), &duplicate, 0, FALSE,
                              DUPLICATE_SAME_ACCESS));
        CHECK(duplicate && duplicate != pair[i]);
        CHECK(CloseHandle(pair[i]));
        unsigned char bytes[6];
        memset(bytes, 0xa7, sizeof(bytes));
        CHECK(!query(pair[i], (PBOOL)(bytes + 1)));
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER && bytes[1] == 0xa7);
        CHECK(query(duplicate, (PBOOL)(bytes + 1)));
        BOOL state;
        memcpy(&state, bytes + 1, sizeof(state));
        CHECK((state == FALSE || state == TRUE) && bytes[0] == 0xa7 && bytes[5] == 0xa7);
        DWORD ready = WaitForSingleObject(duplicate, 0);
        CHECK(ready == WAIT_OBJECT_0 || ready == WAIT_TIMEOUT);
        CHECK(k32_query(duplicate, &state) && (state == FALSE || state == TRUE));
        CHECK(CloseHandle(duplicate));
    }
    CHECK(FreeLibrary(base));
    puts("PASS kernel_memory_pressure");
    return 0;
}
