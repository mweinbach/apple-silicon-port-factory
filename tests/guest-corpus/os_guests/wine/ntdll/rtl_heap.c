// Cross-call NT and Win32 heaps from Win64, including stack arguments 5 and 6.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define NT(result, fn, ...)                                               \
    result(WINAPI *p##fn)(__VA_ARGS__) = (void *)GetProcAddress(nt, #fn); \
    CHECK(p##fn != NULL)

typedef LONG(WINAPI *heap_callback)(HANDLE, void *);
typedef struct {
    HANDLE wanted;
    unsigned calls, hits;
    LONG reply;
} heap_visit;

static LONG WINAPI visit_heap(HANDLE heap, void *context) {
    heap_visit *state = context;
    if (!state || (!state->calls && heap != GetProcessHeap()))
        return (LONG)0xc000000d;
    state->calls++;
    if (heap == state->wanted) {
        void *block = HeapAlloc(heap, 0, 33);
        if (!block || !HeapFree(heap, 0, block))
            return (LONG)0xc0000017;
        state->hits++;
    }
    return state->reply;
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    NT(HANDLE, RtlCreateHeap, ULONG, void *, SIZE_T, SIZE_T, void *, void *);
    NT(HANDLE, RtlDestroyHeap, HANDLE);
    NT(LONG, RtlEnumProcessHeaps, heap_callback, void *);
    NT(BOOLEAN, RtlValidateHeap, HANDLE, ULONG, const void *);
    NT(BOOLEAN, RtlLockHeap, HANDLE);
    NT(BOOLEAN, RtlUnlockHeap, HANDLE);
    NT(LONG, RtlWalkHeap, HANDLE, void *);
    NT(LONG, RtlQueryHeapInformation, HANDLE, ULONG, void *, SIZE_T, SIZE_T *);
    NT(LONG, RtlSetHeapInformation, HANDLE, ULONG, void *, SIZE_T);
    NT(BOOLEAN, RtlGetUserInfoHeap, HANDLE, ULONG, void *, void **, ULONG *);
    NT(BOOLEAN, RtlSetUserFlagsHeap, HANDLE, ULONG, void *, ULONG, ULONG);
    NT(BOOLEAN, RtlSetUserValueHeap, HANDLE, ULONG, void *, void *);
    NT(void *, RtlAllocateHeap, HANDLE, ULONG, SIZE_T);
    NT(BOOLEAN, RtlFreeHeap, HANDLE, ULONG, void *);

    BYTE params[97] = {0}, outputs[16], entry[50];
    ULONG length = 96, mode = 2;
    SIZE_T returned = 0;
    memcpy(params + 1, &length, sizeof(length));
    params[73] = 1; // Unsupported caller-supplied heap commit routine
    CHECK(!pRtlCreateHeap(0, NULL, 0, 0, NULL, params + 1));
    params[73] = 0;
    HANDLE h = pRtlCreateHeap(0, NULL, 0, 0, NULL, params + 1);
    CHECK(h && h != GetProcessHeap());
    heap_visit visit = {h, 0, 0, 0};
    CHECK(pRtlEnumProcessHeaps(visit_heap, &visit) == 0);
    CHECK(visit.calls >= 2 && visit.hits == 1);
    visit.calls = visit.hits = 0;
    visit.reply = (LONG)0x8000001a;
    CHECK(pRtlEnumProcessHeaps(visit_heap, &visit) == visit.reply);
    CHECK(visit.calls == 1 && visit.hits == 0);
    memset(outputs, 0xcd, sizeof(outputs));
    CHECK(pRtlQueryHeapInformation(h, 0, NULL, 0, (SIZE_T *)(outputs + 5)) == (LONG)0xc0000023);
    memcpy(&returned, outputs + 5, 8);
    CHECK(returned == 4);
    CHECK(pRtlSetHeapInformation(h, 0, &mode, 4) == (LONG)0xc00000bb);
    mode = 0;
    CHECK(pRtlSetHeapInformation(h, 0, &mode, 4) == 0);
    CHECK(pRtlQueryHeapInformation(h, 0, outputs + 1, 4, (SIZE_T *)(outputs + 5)) == 0);
    memcpy(&mode, outputs + 1, 4);
    CHECK(mode == 0 && outputs[0] == 0xcd && outputs[13] == 0xcd);

    BYTE *block = HeapAlloc(h, 0xd00 | HEAP_ZERO_MEMORY, 29);
    CHECK(block && block[0] == 0 && block[28] == 0);
    CHECK(pRtlValidateHeap(h, 0, block) && !pRtlValidateHeap(GetProcessHeap(), 0, block));
    CHECK(HeapSize(h, 0, block) == 29);
    CHECK(pRtlSetUserValueHeap(h, 0, block, h));
    CHECK(pRtlSetUserFlagsHeap(h, 0, block, 0x400, 0x200));
    CHECK(!pRtlSetUserFlagsHeap(h, 0, block, 0x100, 0) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pRtlGetUserInfoHeap(h, 0, block, (void **)(outputs + 1), (ULONG *)(outputs + 9)));
    void *user = NULL;
    ULONG flags = 0;
    memcpy(&user, outputs + 1, 8);
    memcpy(&flags, outputs + 9, 4);
    CHECK(user == h && flags == 0xa00 && outputs[13] == 0xcd);

    CHECK(pRtlLockHeap(h) && HeapLock(h));
    memset(entry, 0xcd, sizeof(entry));
    memset(entry + 1, 0, 8);
    CHECK(pRtlWalkHeap(h, entry + 1) == 0);
    memcpy(&user, entry + 1, 8);
    memcpy(&returned, entry + 9, 8);
    CHECK(user == block && returned == 29);
    CHECK(entry[19] == 0x11 && entry[20] == 0x40 && entry[21] == 0xcd);
    CHECK(pRtlWalkHeap(h, entry + 1) == (LONG)0x8000001a);
    CHECK(HeapUnlock(h) && pRtlUnlockHeap(h));
    CHECK(pRtlFreeHeap(h, 0, block));
    block = pRtlAllocateHeap(h, HEAP_ZERO_MEMORY, 33);
    CHECK(block && HeapFree(h, 0, block));
    CHECK(pRtlDestroyHeap(h) == NULL);
    CHECK(!pRtlValidateHeap(h, 0, NULL));
    CHECK(pRtlDestroyHeap(GetProcessHeap()) == GetProcessHeap());
    puts("rtl_heap: ok");
    puts("PASS rtl_heap");
    return 0;
}
