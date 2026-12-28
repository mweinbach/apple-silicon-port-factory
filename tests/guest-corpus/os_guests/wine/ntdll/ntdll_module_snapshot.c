#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

typedef struct {
    void *section, *client, *target;
    ULONG_PTR delta;
    void *client_pair, *target_pair;
    HANDLE pid, thread;
    ULONG flags;
    SIZE_T next, committed, reserved;
    void *modules;
    void *other[13];
} query_buffer;

typedef query_buffer *(WINAPI *create_fn)(ULONG, BOOLEAN);
typedef LONG(WINAPI *destroy_fn)(query_buffer *);
typedef LONG(WINAPI *query_fn)(HANDLE, ULONG, query_buffer *);
typedef LONG(WINAPI *modules_fn)(void *, ULONG, ULONG *);

_Static_assert(sizeof(query_buffer) == 0xd0 && offsetof(query_buffer, pid) == 0x30, "x64 descriptor");
_Static_assert(offsetof(query_buffer, flags) == 0x40 && offsetof(query_buffer, next) == 0x48, "flags");
_Static_assert(offsetof(query_buffer, modules) == 0x60, "module destination");

#define BAD_ID ((LONG)0xc000000b)
#define BAD_ARGUMENT ((LONG)0xc000000d)
#define SHORT_BUFFER ((LONG)0xc0000004)
#define NO_MEMORY ((LONG)0xc0000017)
#define INACCESSIBLE ((LONG)0xc0000005)
#define UNSUPPORTED ((LONG)0xc00000bb)
#define SENTINEL 0x10203040u
#define MODULES 1u

int main(void) {
    HMODULE dll = GetModuleHandleW(L"ntdll.dll");
    CHECK(dll);
    create_fn create = (create_fn)(void *)GetProcAddress(dll, "RtlCreateQueryDebugBuffer");
    destroy_fn destroy = (destroy_fn)(void *)GetProcAddress(dll, "RtlDestroyQueryDebugBuffer");
    query_fn query = (query_fn)(void *)GetProcAddress(dll, "RtlQueryProcessDebugInformation");
    modules_fn modules = (modules_fn)(void *)GetProcAddress(dll, "LdrQueryProcessModuleInformation");
    CHECK(create && destroy && query && modules);
    HANDLE pid = (HANDLE)(uintptr_t)GetCurrentProcessId();
    ULONG needed = 0;
    CHECK(modules(NULL, 0, &needed) == SHORT_BUFFER);
    CHECK(needed > 8 && needed < 0x400000 - sizeof(query_buffer));
    unsigned char *reference = calloc(1, needed);
    CHECK(reference && modules(reference, needed, NULL) == 0);
    SetLastError(SENTINEL);
    CHECK(!create(0, TRUE));
    CHECK(!create(0x7fffffff, FALSE));
    query_buffer *small = create(1, FALSE), *medium = create(4097, FALSE);
    query_buffer *b = create(0, FALSE);
    CHECK(small && medium && b && small != b);
    CHECK(small->reserved == 4096 && medium->reserved == 8192);
    CHECK(small->committed == 4096 && medium->committed == 4096);
    CHECK(b->reserved == 0x400000 && b->committed == 4096 && b->next == sizeof(*b));
    CHECK(b->client == b && !b->flags && !b->modules);
    CHECK(query((HANDLE)((uintptr_t)pid | (1ULL << 32)), MODULES, b) == BAD_ID);
    CHECK(query((HANDLE)((uintptr_t)pid ^ 1), MODULES, b) == BAD_ID);
    CHECK(query(pid, MODULES | 4, b) == UNSUPPORTED);
    CHECK(query(pid, MODULES, (query_buffer *)((char *)b + 1)) == BAD_ARGUMENT);
    CHECK(!b->flags && !b->modules);
    if (needed + sizeof(*b) > small->reserved) {
        CHECK(query(pid, MODULES, small) == NO_MEMORY && !small->modules);
    } else {
        CHECK(!query(pid, MODULES, small));
        CHECK(!memcmp(small->modules, reference, needed));
    }
    CHECK(!query(pid, MODULES, b));
    CHECK(b->pid == pid && b->flags == MODULES && b->client == b);
    CHECK(b->modules == (unsigned char *)b + sizeof(*b));
    CHECK(b->next == sizeof(*b) + needed && b->reserved >= b->committed);
    CHECK(b->committed == ((b->next + 4095) & ~(SIZE_T)4095));
    CHECK(!memcmp(b->modules, reference, needed));
    unsigned long marker = 0x11223344u;
    b->modules = &marker;
    b->client = medium;
    b->reserved = (SIZE_T)-1;
    CHECK(!query(pid, MODULES, b));
    CHECK(marker == 0x11223344u && b->client == b && b->reserved == 0x400000);
    CHECK(!memcmp(b->modules, reference, needed));
    CHECK(destroy((query_buffer *)((char *)b + 1)) == BAD_ARGUMENT);
    CHECK(!destroy(b));
    CHECK(destroy(b) == BAD_ARGUMENT);
    CHECK(query(pid, MODULES, b) == BAD_ARGUMENT);
    CHECK(!destroy(small) && !destroy(medium));
    CHECK(GetLastError() == SENTINEL);
    /* The runtime backs debug buffers with private guest reservations.
       Neither protection changes nor same-address reuse can make a
       stale owner eligible to overwrite or release the new occupant. */
    query_buffer *protected = create(0, FALSE);
    CHECK(protected);
    DWORD old = 0, previous = 0;
    CHECK(VirtualProtect(protected, 4096, PAGE_READONLY, &old));
    CHECK(old == PAGE_READWRITE);
    CHECK(query(pid, MODULES, protected) == INACCESSIBLE);
    CHECK(!protected->flags && !protected->modules);
    MEMORY_BASIC_INFORMATION tail;
    CHECK(VirtualQuery((char *)protected + 4096, &tail, sizeof(tail)) == sizeof(tail));
    CHECK(tail.State == MEM_RESERVE && tail.AllocationBase == protected);
    CHECK(VirtualProtect(protected, 4096, old, &previous));
    CHECK(previous == PAGE_READONLY);
    CHECK(!query(pid, MODULES, protected));
    CHECK(!memcmp(protected->modules, reference, needed));
    CHECK(!destroy(protected));

    query_buffer *stale = create(0, FALSE);
    CHECK(stale);
    SIZE_T reserved = stale->reserved;
    CHECK(VirtualFree(stale, 0, MEM_RELEASE));
    CHECK(VirtualAlloc(stale, reserved, MEM_RESERVE, PAGE_READWRITE) == stale);
    CHECK(VirtualAlloc(stale, 4096, MEM_COMMIT, PAGE_READWRITE) == stale);
    unsigned char expected[512];
    memset(expected, 0x6d, sizeof(expected));
    memcpy(stale, expected, sizeof(expected));
    SetLastError(SENTINEL);
    CHECK(query(pid, MODULES, stale) == INACCESSIBLE);
    CHECK(destroy(stale) == BAD_ARGUMENT);
    CHECK(query(pid, MODULES, stale) == BAD_ARGUMENT);
    CHECK(GetLastError() == SENTINEL);
    MEMORY_BASIC_INFORMATION info;
    CHECK(VirtualQuery(stale, &info, sizeof(info)) == sizeof(info));
    CHECK(info.State == MEM_COMMIT && info.RegionSize == 4096 && info.AllocationBase == stale);
    CHECK(!memcmp(stale, expected, sizeof(expected)));
    CHECK(VirtualFree(stale, 0, MEM_RELEASE));
    free(reference);
    puts("PASS ntdll_module_snapshot");
    return 0;
}
