// Verify the 10- and 11-argument NT entry points on private data blocks.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    USHORT length, maximum;
    WCHAR *buffer;
} str16;
_Static_assert(sizeof(str16) == 16, "Win64 UNICODE_STRING");
#define NT(ret, name, ...)                                                 \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(nt, #name); \
    CHECK(p##name != NULL)

static uintptr_t word(const BYTE *p) {
    uintptr_t v;
    memcpy(&v, p, sizeof(v));
    return v;
}
static DWORD dword(const BYTE *p) {
    DWORD v;
    memcpy(&v, p, sizeof(v));
    return v;
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    NT(LONG, RtlCreateProcessParameters, BYTE **, const str16 *, const str16 *, const str16 *, const str16 *,
       const WCHAR *, const str16 *, const str16 *, const str16 *, const str16 *);
    NT(LONG, RtlCreateProcessParametersEx, BYTE **, const str16 *, const str16 *, const str16 *,
       const str16 *, const WCHAR *, const str16 *, const str16 *, const str16 *, const str16 *, DWORD);
    NT(BYTE *, RtlNormalizeProcessParams, BYTE *);
    NT(BYTE *, RtlDeNormalizeProcessParams, BYTE *);
    NT(void, RtlDestroyProcessParameters, BYTE *);
    NT(void, RtlAcquirePebLock, void);
    NT(void, RtlReleasePebLock, void);
    NT(BYTE *, RtlGetCurrentPeb, void);
    NT(BOOL, RtlIsCriticalSectionLockedByThread, void *);

    BYTE *peb = pRtlGetCurrentPeb();
    CHECK(peb);
    void *fast_lock = (void *)word(peb + 0x38);
    CHECK(fast_lock && !pRtlIsCriticalSectionLockedByThread(fast_lock));
    WCHAR exe[] = L"guest.exe", arg[] = L"args", desktop[] = L"desk", shell[] = L"entry";
    str16 image = {sizeof(exe) - 2, sizeof(exe), exe};
    str16 command = {sizeof(arg) - 2, sizeof(arg), arg};
    str16 desk = {sizeof(desktop) - 2, sizeof(desktop), desktop};
    str16 entry = {sizeof(shell) - 2, sizeof(shell), shell};
    WCHAR env[] = L"A=B\0C=D\0";
    BYTE reserved[] = {0xa1, 0x00, 0xe3};
    str16 runtime = {3, 3, (WCHAR *)reserved};
    BYTE slot[10], *params;
    memset(slot, 0xcc, sizeof(slot));
    pRtlAcquirePebLock();
    pRtlAcquirePebLock();
    LONG rc = pRtlCreateProcessParameters((BYTE **)(slot + 1), &image, NULL, NULL, NULL, env, NULL, NULL,
                                          NULL, NULL);
    pRtlReleasePebLock();
    BOOL owned = pRtlIsCriticalSectionLockedByThread(fast_lock);
    pRtlReleasePebLock();
    CHECK(owned && !pRtlIsCriticalSectionLockedByThread(fast_lock));
    CHECK(rc == 0 && slot[0] == 0xcc && slot[9] == 0xcc);
    memcpy(&params, slot + 1, sizeof(params));
    CHECK(params && dword(params + 8) == 0 && word(params + 0x40) == 0x410);
    DWORD size = dword(params + 4);
    CHECK(dword(params) == size && word(params + 0x3f0) == 24);
    CHECK(HeapSize(GetProcessHeap(), 0, params) == size + 24);
    CHECK(word(params + 0x80) == (uintptr_t)(params + size));
    CHECK(!memcmp(params + size, env, sizeof(env)));
    uintptr_t offset = word(params + 0x68);
    CHECK(offset == 0x410 + 520 && word(params + 0x58) == 0);
    CHECK(pRtlNormalizeProcessParams(params) == params && dword(params + 8) == 1);
    CHECK(word(params + 0x68) == (uintptr_t)(params + offset));
    CHECK(!memcmp((void *)word(params + 0x78), exe, sizeof(exe)));
    CHECK(pRtlDeNormalizeProcessParams(params) == params && word(params + 0x68) == offset);
    CHECK(word(params + 0x80) == (uintptr_t)(params + size));
    pRtlDestroyProcessParameters(params);

    CHECK(!pRtlCreateProcessParametersEx(&params, &image, NULL, &command, &command, env, &image, &desk,
                                         &entry, &runtime, 1));
    CHECK(dword(params + 8) == 1 && !memcmp((void *)word(params + 0x78), arg, sizeof(arg)));
    CHECK(!memcmp((void *)word(params + 0xb8), exe, sizeof(exe)));
    CHECK(!memcmp((void *)word(params + 0xc8), desktop, sizeof(desktop)));
    CHECK(!memcmp((void *)word(params + 0xd8), shell, sizeof(shell)));
    CHECK(!memcmp((void *)word(params + 0xe8), reserved, sizeof(reserved)));
    pRtlDestroyProcessParameters(params);
    puts("PASS ntdll_parameters");
    return 0;
}
