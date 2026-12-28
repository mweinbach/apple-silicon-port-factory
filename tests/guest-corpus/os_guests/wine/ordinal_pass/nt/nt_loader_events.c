#undef _WIN32_WINNT
#include "check.h"
typedef struct { USHORT length, maximum; WCHAR *data; } US;
typedef struct { ULONG flags; const US *full, *name; HMODULE base; ULONG size; } notice;
typedef void (CALLBACK *listener)(ULONG, const notice *, void *);
typedef LONG (WINAPI *register_t)(ULONG, listener, void *, void **);
typedef LONG (WINAPI *unregister_t)(void *);
typedef LONG (WINAPI *find_t)(void *, void **);
typedef struct {
    HMODULE base; SIZE_T size; ULONG sequence, timestamp, checksum; WCHAR name[32];
} trace;
typedef trace *(WINAPI *history_t)(void);
typedef void (WINAPI *history_ex_t)(ULONG **, ULONG **, trace ***);
static unregister_t cancel;
static void *first, *second;
static unsigned seen, error;
static HMODULE nested;
static void CALLBACK observe(ULONG why, const notice *p, void *ctx) {
    if (ctx != &seen || !p || p->flags || !p->base || !p->size || !p->name || !p->full) { error = 1; return; }
    if (p->name->length != 2 * wcslen(p->name->data) || p->full->length <= p->name->length) { error = 2; return; }
    if (lstrcmpiW(p->name->data, L"msimg32.dll") == 0) {
        ++seen;
        if (why == 1) {
            if (cancel(second) != 0) { error = 3; return; }
            nested = LoadLibraryW(L"dwmapi.dll");
        } else if (why != 2 || cancel(first) != 0) error = 4;
    } else if (lstrcmpiW(p->name->data, L"dwmapi.dll") == 0) seen += 8;
}
static void CALLBACK retired(ULONG why, const notice *p, void *ctx) { (void)why; (void)p; (void)ctx; error = 5; }
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll");
    CHECK(nt);
    register_t reg = (register_t)(void *)GetProcAddress(nt, "LdrRegisterDllNotification");
    cancel = (unregister_t)(void *)GetProcAddress(nt, "LdrUnregisterDllNotification");
    find_t find = (find_t)(void *)GetProcAddress(nt, "LdrFindEntryForAddress");
    history_t history = (history_t)(void *)GetProcAddress(nt, "RtlGetUnloadEventTrace");
    history_ex_t history_ex = (history_ex_t)(void *)GetProcAddress(nt, "RtlGetUnloadEventTraceEx");
    CHECK(reg && cancel && find && history && history_ex);
    void *entry = (void *)17;
    CHECK((ULONG)find(NULL, &entry) == 0x8000001a && entry == (void *)17);
    CHECK(!find((BYTE *)nt + 32, &entry) && entry && *(HMODULE *)((BYTE *)entry + 48) == nt);
    CHECK((ULONG)reg(0, NULL, NULL, &first) == 0xc000000d && first == NULL);
    CHECK(!reg(0, observe, &seen, &first) && first);
    CHECK(!reg(0, retired, NULL, &second) && first != second && second);
    HMODULE m = LoadLibraryW(L"msimg32.dll");
    CHECK(m && nested && seen == 9 && !error);
    HMODULE again = LoadLibraryW(L"msimg32.dll");
    CHECK(again == m && FreeLibrary(again) && seen == 9);
    CHECK(FreeLibrary(m) && seen == 10 && !error);
    CHECK(FreeLibrary(nested) && seen == 10 && !error);
    CHECK((ULONG)cancel(first) == 0xc000000d);
    CHECK((ULONG)cancel(second) == 0xc000000d);
    ULONG *size, *count;
    trace **entries;
    history_ex(&size, &count, &entries);
    CHECK(size && *size == sizeof(trace) && count && *count == 64 && entries && *entries == history());
    int found = 0;
    for (ULONG i=0; i < *count; ++i) {
        trace *t = *entries + i;
        if (t->base == m && t->size && !lstrcmpiW(t->name, L"msimg32.dll")) found = 1;
    }
    CHECK(found);
    puts("PASS nt_loader_events");
    return 0;
}
