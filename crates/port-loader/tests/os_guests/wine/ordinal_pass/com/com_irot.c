// The Win64 Irot transport exchanges counted bytes, not interface addresses.
#undef _WIN32_WINNT
#include "check.h"

typedef struct { DWORD count; BYTE data[4]; } record;
typedef struct { DWORD count; record *items[]; } list;
typedef HRESULT (WINAPI *reg_fn)(const record *, const record *, const record *,
                                  const FILETIME *, DWORD, DWORD *, void **);
typedef HRESULT (WINAPI *revoke_fn)(DWORD, void **, record **, record **);
typedef HRESULT (WINAPI *running_fn)(const record *);
typedef HRESULT (WINAPI *get_fn)(const record *, record **, DWORD *);
typedef HRESULT (WINAPI *note_fn)(DWORD, const FILETIME *);
typedef HRESULT (WINAPI *time_fn)(const record *, FILETIME *);
typedef HRESULT (WINAPI *enum_fn)(list **);
typedef void (WINAPI *free_fn)(void *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE com = LoadLibraryW(L"combase.dll");
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(com && rpc);
    reg_fn reg = (reg_fn)(void *)GetProcAddress(com,"InternalIrotRegister");
    revoke_fn revoke = (revoke_fn)(void *)GetProcAddress(com,"InternalIrotRevoke");
    running_fn running = (running_fn)(void *)GetProcAddress(com,"InternalIrotIsRunning");
    get_fn get = (get_fn)(void *)GetProcAddress(com,"InternalIrotGetObject");
    note_fn note = (note_fn)(void *)GetProcAddress(com,"InternalIrotNoteChangeTime");
    time_fn changed = (time_fn)(void *)GetProcAddress(com,"InternalIrotGetTimeOfLastChange");
    enum_fn enumerate = (enum_fn)(void *)GetProcAddress(com,"InternalIrotEnumRunning");
    free_fn release = (free_fn)(void *)GetProcAddress(rpc,"I_RpcFree");
    CHECK(reg && revoke && running && get && note && changed && enumerate && release);

    record key = {4,{0x49,0,0x52,0x54}}, value = {2,{7,8}}, name = {1,{0xff}};
    FILETIME when = {0x11223344,0x88776655}, readback = {0};
    DWORD first = 11, second = 0, found = 0;
    void *ctx = (void *)13, *duplicate = NULL;
    record *result = NULL, *moniker = NULL;
    CHECK(running(&key) == S_FALSE);
    CHECK(reg(&key,&value,&name,&when,4,&first,&ctx) == E_INVALIDARG);
    CHECK(first == 11 && ctx == (void *)13);
    CHECK(reg(&key,&value,&name,&when,1,&first,&ctx) == S_OK && first && ctx);
    value.data[0] = 42;
    CHECK(reg(&key,&value,&name,&when,0,&second,&duplicate) == (HRESULT)0x401e7);
    CHECK(first != second && ctx != duplicate && running(&key) == S_OK);
    CHECK(changed(&key,&readback) == S_OK && !memcmp(&readback,&when,8));
    when.dwLowDateTime++;
    CHECK(note(first,&when) == S_OK);
    CHECK(changed(&key,&readback) == S_OK && !memcmp(&readback,&when,8));
    CHECK(get(&key,&result,&found) == S_OK && found == first);
    CHECK(result && result->count == 2 && result->data[0] == 7);
    result->data[0] = 32;
    release(result);

    list *names = NULL;
    CHECK(enumerate(&names) == S_OK && names && names->count == 2);
    for (DWORD i = 0; i < names->count; ++i) {
        CHECK(names->items[i]->count == 1 && names->items[i]->data[0] == 0xff);
        release(names->items[i]);
    }
    release(names);
    result = (record *)23;
    CHECK(revoke(first,&duplicate,&result,&moniker) == E_INVALIDARG);
    CHECK(duplicate && result == (record *)23 && !moniker);
    CHECK(revoke(first,&ctx,&result,&moniker) == S_OK && !ctx);
    CHECK(result->data[0] == 7 && moniker->data[0] == 0xff);
    release(result);
    release(moniker);
    CHECK(note(first,&when) == E_INVALIDARG);
    CHECK(get(&key,&result,&found) == S_OK && found == second && result->data[0] == 42);
    release(result);
    CHECK(revoke(second,&duplicate,&result,&moniker) == S_OK && !duplicate);
    release(result);
    release(moniker);
    CHECK(running(&key) == S_FALSE);
    CHECK(get(&key,&result,&found) == (HRESULT)0x800401e3 && !found && !result);
    puts("PASS com_irot");
    return 0;
}
