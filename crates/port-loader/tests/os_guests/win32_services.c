// Call into split DLLs and API sets from a real x86-64 PE. These probes include
// nested calls back to guest code, movable handles and a thread that exits
// before it can signal successful startup.
#include "check.h"

#define BIND(module, result, symbol, ...) \
    result (WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(module, #symbol); \
    CHECK(symbol != NULL)

static int memory_handles(void) {
    const UINT flags = GMEM_MOVEABLE | GMEM_ZEROINIT;
    HGLOBAL mem = GlobalAlloc(flags, 17);
    CHECK(mem && GlobalSize(mem) >= 17);
    BYTE *p = GlobalLock(mem);
    CHECK(p && GlobalHandle(p) == mem && LocalHandle(p) == mem);
    for (int i = 0; i != 17; ++i) {
        CHECK(p[i] == 0);
        p[i] = (BYTE)(i + 1);
    }
    CHECK(LocalLock(mem) == p && (GlobalFlags(mem) & GMEM_LOCKCOUNT) == 2);
    CHECK(GlobalUnlock(mem));
    CHECK(!GlobalReAlloc(mem, 0, GMEM_MOVEABLE));
    SetLastError(0x1234);
    CHECK(!LocalUnlock(mem) && GetLastError() == ERROR_SUCCESS);
    CHECK(GlobalReAlloc(mem, 4096, flags) == mem);
    p = GlobalLock(mem);
    CHECK(p && p[0] == 1 && p[16] == 17 && p[4095] == 0);
    CHECK(!GlobalUnlock(mem) && GetLastError() == ERROR_SUCCESS);
    CHECK(GlobalReAlloc(mem, 0, GMEM_MOVEABLE) == mem);
    CHECK((GlobalFlags(mem) & GMEM_DISCARDED) && !GlobalLock(mem) && GetLastError() == ERROR_DISCARDED);
    CHECK(!GlobalFree(mem));
    return 0;
}

static int CALLBACK compare_numbers(const void *a, const void *b, LPARAM cookie) {
    if (cookie != (LPARAM)0x1234000089abcdefULL) return 0;
    return *(const int *)a - *(const int *)b;
}

static int common_controls(void) {
    HMODULE dll = LoadLibraryW(L"comctl32.dll");
    HMODULE contract = LoadLibraryW(L"ext-ms-win-shell-comctl32-da-l1-1-0.dll");
    CHECK(dll && contract);
    BIND(contract, void *, DPA_Create, int);
    BIND(dll, int, DPA_InsertPtr, void *, int, void *);
    BIND(dll, BOOL, DPA_Sort, void *, void *, LPARAM);
    BIND(dll, int *, DPA_GetPtr, void *, INT_PTR);
    BIND(dll, BOOL, DPA_Destroy, void *);
    CHECK((void *)DPA_Create == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(328)));
    CHECK((void *)DPA_Sort == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(338)));
    void *array = DPA_Create(4);
    CHECK(array);
    int values[] = {4, -1, 2, -1};
    for (int i = 0; i < 4; i++) CHECK(DPA_InsertPtr(array, i, &values[i]) == i);
    CHECK(DPA_Sort(array, (void *)compare_numbers, (LPARAM)0x1234000089abcdefULL));
    CHECK(DPA_GetPtr(array, 0) == &values[1] && DPA_GetPtr(array, 1) == &values[3]);
    CHECK(DPA_GetPtr(array, 2) == &values[2] && DPA_GetPtr(array, 3) == &values[0]);
    CHECK(!DPA_GetPtr(array, 4));
    CHECK(DPA_Destroy(array));
    CHECK(FreeLibrary(contract) && FreeLibrary(dll));
    return 0;
}

typedef struct provider {
    const void **vtbl;
    LONG refs;
    BOOL reentered;
    void **slot;
    void (WINAPI *release_slot)(void **);
} provider;

static const GUID provider_id = {0x6d5140c1, 0x7436, 0x11ce, {0x80,0x34,0,0xaa,0,0x60,9,0xfa}};
static const GUID service_id = {0x2345, 0x1234, 0x5678, {1,2,3,4,5,6,7,8}};
static ULONG WINAPI add_ref(provider *obj) { return ++obj->refs; }
static ULONG WINAPI release(provider *obj) {
    if (obj->slot) {
        void *p = obj;
        memcpy(&p, obj->slot, sizeof(p));
        if (!p) {
            obj->reentered = TRUE;
            obj->release_slot(obj->slot);
        }
    }
    return --obj->refs;
}
static HRESULT WINAPI query(provider *obj, const GUID *iid, void **out) {
    *out = NULL;
    if (memcmp(iid, &provider_id, sizeof(*iid))) return E_NOINTERFACE;
    *out = obj;
    add_ref(obj);
    return S_OK;
}
static HRESULT WINAPI service(provider *obj, const GUID *sid, const GUID *iid, void **out) {
    if (memcmp(sid, &service_id, sizeof(*sid))) return E_NOINTERFACE;
    return query(obj, iid, out);
}

static int service_provider(void) {
    HMODULE mod = LoadLibraryW(L"api-ms-win-shcore-comhelpers-l1-1-0.dll");
    CHECK(mod);
    BIND(mod, HRESULT, IUnknown_QueryService, void *, const GUID *, const GUID *, void **);
    BIND(mod, void, IUnknown_AtomicRelease, void **);
    BIND(mod, void, IUnknown_Set, void **, void *);
    const void *table[] = {(void *)query, (void *)add_ref, (void *)release, (void *)service};
    provider obj = {table, 1, FALSE, NULL, IUnknown_AtomicRelease};
    void *out = &obj;
    CHECK(IUnknown_QueryService(&obj, &provider_id, &provider_id, &out) == E_NOINTERFACE);
    CHECK(!out && obj.refs == 1);
    CHECK(IUnknown_QueryService(&obj, &service_id, &provider_id, &out) == S_OK);
    CHECK(out == &obj && obj.refs == 2);
    IUnknown_AtomicRelease(&out);
    CHECK(!out && obj.refs == 1);
    BYTE *storage = calloc(1, sizeof(out) + 2);
    CHECK(storage);
    storage[0] = storage[sizeof(out) + 1] = 0x5a;
    obj.slot = (void **)(storage + 1);
    IUnknown_Set(obj.slot, &obj);
    IUnknown_Set(obj.slot, &obj);
    CHECK(obj.refs == 2 && !obj.reentered);
    IUnknown_AtomicRelease(obj.slot);
    CHECK(obj.refs == 1 && obj.reentered);
    CHECK(storage[0] == 0x5a && storage[sizeof(out) + 1] == 0x5a);
    free(storage);
    CHECK(FreeLibrary(mod));
    return 0;
}

typedef struct worker {
    HANDLE gate;
    volatile LONG phase;
    HRESULT (WINAPI *release_inherited)(void);
} worker;
static DWORD WINAPI start_worker(void *arg) {
    worker *w = arg;
    InterlockedExchange(&w->phase, 1);
    return 0;
}
static DWORD WINAPI run_worker(void *arg) {
    worker *w = arg;
    if (WaitForSingleObject(w->gate, 5000) != WAIT_OBJECT_0 || w->phase != 1) return 1;
    if (w->release_inherited() != S_OK || w->release_inherited() != E_NOINTERFACE) return 2;
    InterlockedExchange(&w->phase, 2);
    ExitThread(0x31415926);
}
static DWORD WINAPI abort_start(void *arg) {
    (void)arg;
    ExitThread(0x27182818);
}

static int shell_workers(void) {
    HMODULE mod = LoadLibraryW(L"shcore.dll");
    CHECK(mod);
    BIND(mod, HRESULT, SHCreateThreadRef, LONG *, void **);
    BIND(mod, HRESULT, SHSetThreadRef, void *);
    BIND(mod, void, SetProcessReference, void *);
    BIND(mod, HRESULT, SHReleaseThreadRef, void);
    BIND(mod, void, IUnknown_AtomicRelease, void **);
    BIND(mod, BOOL, SHCreateThreadWithHandle, LPTHREAD_START_ROUTINE, void *, DWORD,
         LPTHREAD_START_ROUTINE, HANDLE *);
    LONG count = 0;
    void *ref = NULL;
    CHECK(SHCreateThreadRef(&count, &ref) == S_OK && ref && count == 1);
    CHECK(SHSetThreadRef(ref) == S_OK);
    SetProcessReference(ref);
    worker data = {CreateEventW(NULL, TRUE, FALSE, NULL), 0, SHReleaseThreadRef};
    CHECK(data.gate);
    HANDLE thread = INVALID_HANDLE_VALUE;
    CHECK(!SHCreateThreadWithHandle(run_worker, &data, 2 | 4 | 8, abort_start, &thread));
    CHECK(!thread && count == 1 && !data.phase);
    CHECK(SHCreateThreadWithHandle(run_worker, &data, 2 | 4 | 8, start_worker, &thread));
    CHECK(thread && data.phase == 1 && count == 3);
    CHECK(WaitForSingleObject(thread, 0) == WAIT_TIMEOUT && SetEvent(data.gate));
    CHECK(WaitForSingleObject(thread, 5000) == WAIT_OBJECT_0);
    DWORD code;
    CHECK(GetExitCodeThread(thread, &code) && code == 0x31415926);
    CHECK(data.phase == 2 && count == 1);
    CHECK(CloseHandle(data.gate) && CloseHandle(thread));
    SetProcessReference(NULL);
    CHECK(SHSetThreadRef(NULL) == S_OK);
    IUnknown_AtomicRelease(&ref);
    CHECK(!ref && !count && FreeLibrary(mod));
    return 0;
}

static int profile_block(void) {
    HMODULE mod = LoadLibraryW(L"userenv.dll");
    CHECK(mod && !GetProcAddress(mod, "RegOpenKeyExW"));
    BIND(mod, BOOL, CreateEnvironmentBlock, void **, HANDLE, BOOL);
    BIND(mod, BOOL, DestroyEnvironmentBlock, void *);
    CHECK(SetEnvironmentVariableW(L"PortGuestProfileTest", L"seed"));
    void *block;
    CHECK(CreateEnvironmentBlock(&block, NULL, TRUE) && block);
    CHECK(SetEnvironmentVariableW(L"PortGuestProfileTest", NULL));
    int found = 0;
    for (WCHAR *item = block; *item; item += wcslen(item) + 1)
        if (!wcscmp(item, L"PortGuestProfileTest=seed")) found++;
    CHECK(found == 1);
    CHECK(DestroyEnvironmentBlock(block) && FreeLibrary(mod));
    return 0;
}

static int namespace_presence(void) {
    HMODULE native = GetModuleHandleW(L"ntdll.dll");
    HMODULE base = LoadLibraryW(L"kernelbase.dll");
    CHECK(base && native);
    BIND(native, LONG, ApiSetQueryApiSetPresence, const void *, BYTE *);
    BIND(native, LONG, ApiSetQueryApiSetPresenceEx, const void *, BYTE *, BYTE *);
    BIND(base, BOOL, IsApiSetImplemented, const char *);
    // Only the legacy lookup follows a different revision or accepts a DLL suffix.
    struct {
        const WCHAR *name;
        BYTE legacy, known, present;
        LONG status;
    } cases[] = {
        {L"api-ms-win-core-console-l1-1-0", 1, 1, 1, 0},
        {L"API-MS-WIN-CORE-CONSOLE-L1-1-9", 1, 0, 0, 0},
        {L"api-ms-win-deprecated-apis-advapi-l1-1-0", 0, 1, 0, 0},
        {L"api-ms-win-core-console-l1-1-0.dll", 1, 0xff, 0xff, (LONG)0xc000000d},
        {L"api-ms-win-core-nosuchcontract-l1-1-0", 0, 0, 0, 0},
    };
    for (size_t i = 0; i < sizeof(cases) / sizeof(*cases); ++i) {
        BYTE desc[18], name[128], bytes[4] = {0xaa, 0xff, 0xff, 0xbb};
        memset(desc, 0x5a, sizeof(desc));
        memset(name, 0xcc, sizeof(name));
        USHORT len = (USHORT)(wcslen(cases[i].name) * 2);
        CHECK(len < sizeof(name));
        BYTE *ptr = name + 1;
        memcpy(ptr, cases[i].name, len);
        memcpy(desc + 1, &len, 2);
        memcpy(desc + 9, &ptr, 8);
        CHECK(!ApiSetQueryApiSetPresence(desc + 1, bytes + 1));
        CHECK(bytes[1] == cases[i].legacy && bytes[2] == 0xff);
        bytes[1] = 0xff;
        CHECK(ApiSetQueryApiSetPresenceEx(desc + 1, bytes + 1, bytes + 2) == cases[i].status);
        CHECK(bytes[0] == 0xaa && bytes[1] == cases[i].known &&
              bytes[2] == cases[i].present && bytes[3] == 0xbb);
    }
    CHECK(IsApiSetImplemented("api-ms-win-core-console-l1-1-0"));
    CHECK(!IsApiSetImplemented("kernel32.dll"));
    CHECK(!IsApiSetImplemented("api-ms-win-core-console-l1-1-9"));
    CHECK(!IsApiSetImplemented("api-ms-win-core-console-l1-1-0.dll"));
    CHECK(!IsApiSetImplemented("api-ms-win-deprecated-apis-advapi-l1-1-0"));
    CHECK(FreeLibrary(base));
    return 0;
}

static int mirrored_icon(void) {
    HMODULE dll = LoadLibraryW(L"comctl32.dll");
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(dll && user && gdi);
    BOOL (WINAPI *mirror)(HICON *, HICON *) = (void *)GetProcAddress(dll, MAKEINTRESOURCEA(414));
    CHECK(mirror);
    BIND(user, HICON, CreateIconFromResourceEx, BYTE *, DWORD, BOOL, DWORD, int, int, UINT);
    BIND(user, BOOL, GetIconInfo, HICON, ICONINFO *);
    BIND(user, BOOL, DestroyIcon, HICON);
    BIND(gdi, LONG, GetBitmapBits, HBITMAP, LONG, void *);
    BIND(gdi, BOOL, DeleteObject, HGDIOBJ);
    struct {
        BITMAPINFOHEADER header;
        DWORD pixels[3];
        BYTE mask[4];
    } dib = {
        {sizeof(BITMAPINFOHEADER), 3, 2, 1, 32, BI_RGB, 0, 0, 0, 0, 0},
        {0xff120102u, 0x80345678u, 0xffabcd12u}, {0x80, 0, 0, 0}
    };
    HICON icon = CreateIconFromResourceEx((BYTE *)&dib, sizeof(dib), TRUE, 0x30000, 3, 1, 0);
    CHECK(icon);
    HICON bad = (HICON)(INT_PTR)-1;
    CHECK(!mirror(&icon, &bad));
    for (int i = 0; i != 2; ++i) {
        CHECK(mirror(&icon, NULL));
        ICONINFO info;
        CHECK(GetIconInfo(icon, &info) && info.fIcon && info.hbmColor && info.hbmMask);
        DWORD pixels[3];
        BYTE mask[2];
        CHECK(GetBitmapBits(info.hbmColor, sizeof(pixels), pixels) == sizeof(pixels));
        CHECK(GetBitmapBits(info.hbmMask, sizeof(mask), mask) == sizeof(mask));
        CHECK(pixels[0] == dib.pixels[i ? 0 : 2] && pixels[1] == dib.pixels[1]);
        CHECK(pixels[2] == dib.pixels[i ? 2 : 0] && mask[0] == (i ? 0x80 : 0x20));
        CHECK(DeleteObject(info.hbmColor) && DeleteObject(info.hbmMask));
    }
    CHECK(DestroyIcon(icon));
    CHECK(FreeLibrary(gdi) && FreeLibrary(user) && FreeLibrary(dll));
    return 0;
}

static int installer_ordinals(void) {
    HMODULE dll = LoadLibraryW(L"msi.dll");
    CHECK(dll);
    BIND(dll, UINT, MsiCreateRecord, UINT);
    BIND(dll, UINT, MsiCloseHandle, UINT);
    UINT (WINAPI *count)(UINT) = (void *)GetProcAddress(dll, MAKEINTRESOURCEA(115));
    int (WINAPI *get)(UINT, UINT) = (void *)GetProcAddress(dll, MAKEINTRESOURCEA(116));
    UINT (WINAPI *set)(UINT, UINT, int) = (void *)GetProcAddress(dll, MAKEINTRESOURCEA(121));
    CHECK(count && (FARPROC)count == GetProcAddress(dll, "MsiRecordGetFieldCount"));
    CHECK(get && (FARPROC)get == GetProcAddress(dll, "MsiRecordGetInteger"));
    CHECK(set && (FARPROC)set == GetProcAddress(dll, "MsiRecordSetInteger"));
    UINT record = MsiCreateRecord(2);
    CHECK(record && count(record) == 2);
    CHECK(set(record, 2, -12345) == ERROR_SUCCESS);
    CHECK(get(record, 2) == -12345);
    CHECK(MsiCloseHandle(record) == ERROR_SUCCESS);
    CHECK(set(record, 1, 1) == ERROR_INVALID_HANDLE);
    CHECK(FreeLibrary(dll));
    return 0;
}

static int desktop_ordinals(void) {
    HMODULE user = LoadLibraryW(L"user32.dll");
    HMODULE theme = LoadLibraryW(L"uxtheme.dll");
    CHECK(user && theme);
    FARPROC context = GetProcAddress(user, MAKEINTRESOURCEA(2521));
    FARPROC open = GetProcAddress(theme, MAKEINTRESOURCEA(61));
    CHECK(context && context == GetProcAddress(user, "GetProcessUIContextInformation"));
    CHECK(open && open == GetProcAddress(theme, "OpenThemeDataEx"));
    CHECK(!GetProcAddress(theme, MAKEINTRESOURCEA(2521)));
    // Wine 12 uxtheme.spec declares 17 as a noname stub. Only ordinal
    // lookup reaches the exception thunk. Neither spelling is a PE name.
    FARPROC from_data = GetProcAddress(theme, MAKEINTRESOURCEA(17));
    CHECK(from_data && from_data != open);
    CHECK(!GetProcAddress(theme, "OpenThemeFileFromData"));
    CHECK(!GetProcAddress(theme, "#17"));
    CHECK(!GetProcAddress(user, MAKEINTRESOURCEA(61)));
    BOOL (WINAPI *query)(HANDLE, void *) = (void *)context;
    BYTE info[10];
    memset(info, 0x7b, sizeof(info));
    CHECK(query(GetCurrentProcess(), info + 1));
    CHECK(info[0] == 0x7b && info[9] == 0x7b);
    for (unsigned i = 1; i < 9; ++i) CHECK(!info[i]);
    CHECK(!query(GetCurrentProcess(), NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    // Classic desktop mode has no themed handle to return.
    HANDLE (WINAPI *open_theme)(HWND, LPCWSTR, DWORD) = (void *)open;
    CHECK(!open_theme(NULL, L"BUTTON", 0));
    CHECK(FreeLibrary(theme) && FreeLibrary(user));
    return 0;
}

int main(void) {
    CHECK(desktop_ordinals() == 0);
    CHECK(installer_ordinals() == 0);
    CHECK(namespace_presence() == 0);
    CHECK(mirrored_icon() == 0);
    CHECK(memory_handles() == 0);
    CHECK(common_controls() == 0);
    CHECK(service_provider() == 0);
    CHECK(shell_workers() == 0);
    CHECK(profile_block() == 0);
    puts("PASS win32_services");
    return 0;
}
