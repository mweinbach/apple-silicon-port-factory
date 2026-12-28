// Win64 guest-only keyed synchronization. No GPU, driver or privileged calls.
#undef _WIN32_WINNT
#include "check.h"
typedef LONG(WINAPI *Api)(void *);
typedef struct {
    UINT64 key;
    UINT shared, local;
} Create;
typedef struct {
    Create basic;
    void *data;
    UINT length, flags;
} Create2;
typedef struct {
    UINT shared, local;
} Open;
typedef struct {
    Open basic;
    void *data;
    UINT length;
} Open2;
typedef struct {
    UINT local;
    UINT64 key;
    INT64 *ticks;
    UINT64 fence;
} Acquire;
typedef struct {
    Acquire basic;
    void *data;
    UINT length;
} Acquire2;
typedef struct {
    UINT local;
    UINT64 key, fence;
} Release;
typedef struct {
    Release basic;
    void *data;
    UINT length;
} Release2;
_Static_assert(sizeof(Create) == 16 && sizeof(Open) == 8 && sizeof(Acquire) == 32 && sizeof(Release) == 24,
               "KMT sizes");
_Static_assert(sizeof(Create2) == 32 && sizeof(Open2) == 24 && sizeof(Acquire2) == 48 &&
                   sizeof(Release2) == 40,
               "KMT v2 sizes");

#define LOAD(method)                                                                   \
    Api g##method = (Api)(void *)GetProcAddress(g, "D3DKMT" #method "KeyedMutex");     \
    Api n##method = (Api)(void *)GetProcAddress(n, "NtGdiDdDDI" #method "KeyedMutex"); \
    CHECK(g##method &&n##method)
#define LOAD2(method)                                                                      \
    Api g##method##2 = (Api)(void *)GetProcAddress(g, "D3DKMT" #method "KeyedMutex2");     \
    Api n##method##2 = (Api)(void *)GetProcAddress(n, "NtGdiDdDDI" #method "KeyedMutex2"); \
    CHECK(g##method##2 && n##method##2)
#define INVALID ((LONG)0xc000000d)
static Api acquire, release;
static DWORD WINAPI waiter(void *arg) {
    Acquire *p = arg;
    Release wrong = {p->local, 0, 0};
    if (release(&wrong) != INVALID)
        return 1;
    if (acquire(p) != 0 || p->fence != 0x1122334455667788ull)
        return 2;
    Release send = {p->local, 44, 987};
    if (release(&send) != 0)
        return 3;
    return 0;
}

int main(void) {
    HMODULE g = LoadLibraryW(L"gdi32.dll"), n = LoadLibraryW(L"win32u.dll");
    CHECK(g && n);
    LOAD(Create);
    LOAD(Open);
    LOAD(Acquire);
    LOAD(Release);
    LOAD(Destroy);
    LOAD2(Create);
    LOAD2(Open);
    LOAD2(Acquire);
    LOAD2(Release);
    CHECK(gCreate(NULL) == INVALID && nCreate(NULL) == INVALID);
    CHECK(gOpen(NULL) == INVALID && nOpen(NULL) == INVALID);
    CHECK(gAcquire(NULL) == INVALID && nAcquire(NULL) == INVALID);
    CHECK(gRelease(NULL) == INVALID && nRelease(NULL) == INVALID);
    CHECK(gDestroy(NULL) == INVALID && nDestroy(NULL) == INVALID);
    BYTE guard[18];
    memset(guard, 0xba, sizeof guard);
    Create first = {0xb000000000000055ull, 0, 0};
    memcpy(guard + 1, &first, 16);
    CHECK(nCreate(guard + 1) == 0 && guard[0] == 0xba && guard[17] == 0xba);
    memcpy(&first, guard + 1, 16);
    CHECK(first.shared && !(first.local & 63) && (first.shared & 63) == 2);
    Open second = {first.shared, 0};
    CHECK(gOpen(&second) == 0 && second.local && second.local != first.local);
    CHECK(nDestroy(&first.shared) == INVALID);
    INT64 poll = 0, bounded = -50000000;
    Acquire a = {first.local, 0x55, &poll, 123};
    CHECK(gAcquire(&a) == 0x102 && !a.fence);
    a.key = first.key;
    CHECK(nAcquire(&a) == 0 && !a.fence);
    CHECK(gAcquire(&a) == 0x102);
    acquire = nAcquire;
    release = gRelease;
    Acquire peer = {second.local, 22, &bounded, 0};
    HANDLE thread = CreateThread(NULL, 0, waiter, &peer, 0, NULL);
    CHECK(thread);
    CHECK(WaitForSingleObject(thread, 20) == WAIT_TIMEOUT);
    Release send = {first.local, 22, 0x1122334455667788ull};
    CHECK(nRelease(&send) == 0);
    CHECK(WaitForSingleObject(thread, 7000) == WAIT_OBJECT_0);
    DWORD code = 0xff;
    CHECK(GetExitCodeThread(thread, &code) && !code && CloseHandle(thread));
    a.key = 44;
    CHECK(gAcquire(&a) == 0 && a.fence == 987);
    CHECK(gDestroy(&first.local) == 0 && nDestroy(&first.local) == INVALID);
    CHECK(nAcquire(&peer) == 0x80 && !peer.fence);
    CHECK(nDestroy(&second.local) == 0 && gOpen(&second) == INVALID);

    BYTE initial[3] = {1, 2, 3}, update[3] = {7, 8, 9}, out[5] = {0x99, 0, 0, 0, 0x99};
    Create2 c = {{7, 123, 456}, initial, 3, 2};
    CHECK(gCreate2(&c) == INVALID && c.basic.shared == 123 && c.basic.local == 456);
    c.flags = 1; /* NtSecuritySharing never publishes a legacy global handle. */
    CHECK(nCreate2(&c) == 0 && !c.basic.shared && c.basic.local && c.basic.local != 456);
    Open hidden = {c.basic.local | 2, 0xfeed};
    CHECK(gOpen(&hidden) == INVALID && hidden.local == 0xfeed);
    Acquire2 private_take = {{c.basic.local, 7, &poll, 12}, out + 1, 3};
    CHECK(gAcquire2(&private_take) == 0 && !memcmp(out + 1, initial, 3));
    CHECK(gDestroy(&c.basic.local) == 0);
    c.flags = 0;
    CHECK(nCreate2(&c) == 0);
    Open2 o = {{c.basic.shared, 0}, update, 2};
    CHECK(nOpen2(&o) == INVALID && !o.basic.local);
    o.length = 3;
    CHECK(gOpen2(&o) == 0 && update[0] == 7);
    Acquire2 take = {{o.basic.local, 7, &poll, 12}, out + 1, 3};
    CHECK(nAcquire2(&take) == 0 && !memcmp(out + 1, initial, 3));
    Release2 give = {{o.basic.local, 8, 0x1122334455667788ull}, update, 2};
    CHECK(gRelease2(&give) == INVALID);
    give.length = 3;
    CHECK(nRelease2(&give) == 0);
    take.basic.local = c.basic.local;
    take.basic.key = 8;
    CHECK(gAcquire2(&take) == 0 && take.basic.fence == give.basic.fence && !memcmp(out + 1, update, 3));
    CHECK(out[0] == 0x99 && out[4] == 0x99);
    CHECK(nDestroy(&o.basic.local) == 0 && gDestroy(&c.basic.local) == 0);
    puts("win32u_keyed ok");
    puts("PASS win32u_keyed");
    return 0;
}
