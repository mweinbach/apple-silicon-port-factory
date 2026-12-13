#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT (WINAPI *open_t)(HANDLE *);
typedef HRESULT (WINAPI *close_t)(HANDLE);
typedef HRESULT (WINAPI *list_t)(HANDLE, DWORD, const GUID *, DWORD, UINT *, GUID **);
typedef HRESULT (WINAPI *field_t)(HANDLE, const GUID *, PCWSTR, DWORD *, UINT *, BYTE **);
typedef HRESULT (WINAPI *service_t)(HANDLE, PCWSTR, DWORD *, UINT *, BYTE **);
typedef HRESULT (WINAPI *register_t)(HANDLE, PCWSTR, const GUID *, HANDLE);
typedef HRESULT (WINAPI *fire_t)(HANDLE, PCWSTR, const GUID *);
#define LOAD(dll, type, name) type p_##name = (void *)GetProcAddress(dll, #name); CHECK(p_##name)
#define INVALID_EVENT ((HRESULT)0xc004f019)
#define NOT_REGISTERED ((HRESULT)0xc004f01a)
#define ALREADY_REGISTERED ((HRESULT)0xc004f01b)
#define MISSING ((HRESULT)0xc004f012)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE slc = LoadLibraryW(L"slc.dll"), sppc = LoadLibraryW(L"sppc.dll");
    CHECK(slc && sppc && slc != sppc);
    LOAD(slc, open_t, SLOpen);
    LOAD(sppc, close_t, SLClose);
    LOAD(sppc, list_t, SLGetSLIDList);
    LOAD(slc, field_t, SLGetProductSkuInformation);
    LOAD(sppc, field_t, SLGetApplicationInformation);
    LOAD(sppc, service_t, SLGetServiceInformation);
    LOAD(slc, register_t, SLRegisterEvent);
    LOAD(sppc, register_t, SLUnregisterEvent);
    LOAD(sppc, fire_t, SLFireEvent);
    CHECK(GetProcAddress(slc, "SLFireEvent") && GetProcAddress(sppc, "SLRegisterEvent"));
    CHECK(!GetProcAddress(sppc, "SLGetWindowsInformation") && !GetProcAddress(slc, "SLGetApplicationInformation"));
    HANDLE h = NULL;
    CHECK(p_SLOpen(&h) == S_OK && h);
    UINT count = 0, bytes = 0;
    DWORD type = 0;
    GUID *app = NULL, *sku = NULL, *back = NULL;
    CHECK(p_SLGetSLIDList(h, 0, NULL, 0, &count, &app) == S_OK && count == 1 && app);
    CHECK(p_SLGetSLIDList(h, 0, app, 1, &count, &sku) == S_OK && count == 1 && sku);
    CHECK(p_SLGetSLIDList(h, 1, sku, 0, &count, &back) == S_OK && count == 1 && back);
    CHECK(back != app && !memcmp(back, app, sizeof(*app)) && !LocalFree(back));
    BYTE *data = NULL;
    CHECK(p_SLGetProductSkuInformation(h, sku, L"Name", &type, &bytes, &data) == S_OK);
    CHECK(type == REG_SZ && bytes == 2 * (1 + wcslen((WCHAR *)data)));
    CHECK(!wcscmp((WCHAR *)data, L"Windows(R), Professional edition") && !LocalFree(data));
    CHECK(p_SLGetApplicationInformation(h, app, L"IsKeyManagementService", &type, &bytes, &data) == S_OK);
    CHECK(type == REG_DWORD && bytes == 4 && !*(DWORD *)data && !LocalFree(data));
    CHECK(p_SLGetServiceInformation(h, L"ActivePlugins", &type, &bytes, &data) == S_OK);
    CHECK(type == REG_MULTI_SZ && bytes == 4 && !memcmp(data, "\0\0\0", 4) && !LocalFree(data));
    type = bytes = 123; data = (BYTE *)(uintptr_t)0xaaaa;
    CHECK(p_SLGetProductSkuInformation(h, app, L"Name", &type, &bytes, &data) == MISSING);
    CHECK(p_SLGetServiceInformation(h, L"Unknown", NULL, &bytes, &data) == MISSING);
    CHECK(type == 123 && bytes == 123 && data == (BYTE *)(uintptr_t)0xaaaa);

    HANDLE event = CreateEventW(NULL, FALSE, FALSE, NULL);
    const WCHAR *policy = L"msft:rm/event/policychanged";
    CHECK(event && p_SLRegisterEvent(h, L"invalid", app, event) == INVALID_EVENT);
    CHECK(p_SLRegisterEvent(NULL, policy, app, event) == S_OK);
    CHECK(p_SLRegisterEvent(h, policy, app, event) == ALREADY_REGISTERED);
    CHECK(p_SLUnregisterEvent(h, policy, sku, event) == NOT_REGISTERED);
    CHECK(p_SLFireEvent(h, L"invalid", app) == INVALID_EVENT);
    HRESULT hr = p_SLFireEvent(h, policy, app);
    CHECK(hr == S_OK || hr == E_ACCESSDENIED);
    CHECK(WaitForSingleObject(event, 0) == (hr == S_OK ? WAIT_OBJECT_0 : WAIT_TIMEOUT));
    CHECK(p_SLUnregisterEvent(h, policy, app, event) == S_OK);
    CHECK(p_SLUnregisterEvent(h, policy, app, event) == NOT_REGISTERED);
    CHECK(p_SLFireEvent(h, policy, app) == (hr == S_OK ? NOT_REGISTERED : E_ACCESSDENIED));
    CHECK(WaitForSingleObject(event, 0) == WAIT_TIMEOUT);
    CHECK(CloseHandle(event) && !LocalFree(sku) && !LocalFree(app));
    CHECK(p_SLClose(h) == S_OK && p_SLClose(h) == E_INVALIDARG);
    CHECK(p_SLGetServiceInformation(h, L"ActivePlugins", NULL, &bytes, &data) == E_INVALIDARG);
    CHECK(bytes == 123 && data == (BYTE *)(uintptr_t)0xaaaa);
    puts("PASS aux_slc");
    return 0;
}
