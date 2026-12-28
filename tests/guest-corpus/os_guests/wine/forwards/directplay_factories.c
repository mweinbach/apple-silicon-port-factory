// Wine 12.0-rc2 dpnaddr.spec, dpnlobby.spec, dpaddr.h and dplobby8.h.
// Neither factory requires a network session to create its COM object.
#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <unknwn.h>

typedef HRESULT(WINAPI *Create)(const GUID *, void **, IUnknown *);
static const GUID address = {0x83783300, 0x4063, 0x4c8a, {0x9d, 0xb3, 0x82, 0x83, 0x0a, 0x7f, 0xeb, 0x31}};
static const GUID lobby_client = {0x819074a2, 0x016c, 0x11d3, {0xae, 0x14, 0, 0x60, 0x97, 0xb0, 0x14, 0x11}};
static const GUID lobbied_app = {0x819074a3, 0x016c, 0x11d3, {0xae, 0x14, 0, 0x60, 0x97, 0xb0, 0x14, 0x11}};
static const GUID unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};

static int verify(Create create, const GUID *iid) {
    BYTE guid_bytes[18] = {0}, result[10];
    memset(result, 0x5b, sizeof(result));
    memcpy(guid_bytes + 1, iid, sizeof(*iid));
    void **out = (void **)(result + 1);
    CHECK(create(iid, NULL, NULL) == E_POINTER);
    CHECK(create(NULL, out, NULL) == E_INVALIDARG);
    IUnknown *obj = NULL, *copy = NULL;
    memcpy(&obj, result + 1, sizeof(obj));
    CHECK(!obj);
    CHECK(create(iid, out, (IUnknown *)1) == CLASS_E_NOAGGREGATION);
    CHECK(create((const GUID *)(guid_bytes + 1), out, NULL) == S_OK);
    memcpy(&obj, result + 1, sizeof(obj));
    CHECK(obj && result[0] == 0x5b && result[9] == 0x5b);
    CHECK(IUnknown_QueryInterface(obj, &unknown, (void **)&copy) == S_OK && copy == obj);
    CHECK(IUnknown_Release(copy) == 1);
    CHECK(IUnknown_Release(obj) == 0);
    return 0;
}
int main(void) {
    HMODULE a = LoadLibraryW(L"dpnaddr.dll"), b = LoadLibraryW(L"dpnlobby.dll"),
            net = LoadLibraryW(L"dpnet.dll");
    CHECK(a && b && net && a != b && a != net && b != net);
    CHECK(is_port_builtin(a) && is_port_builtin(b));
    CHECK(GetProcAddress(net, "DirectPlay8Create"));
    CHECK(!GetProcAddress(a, "DirectPlay8LobbyCreate") && !GetProcAddress(b, "DirectPlay8AddressCreate"));
    CHECK(!GetProcAddress(a, "DirectPlay8Create") && !GetProcAddress(b, "DllGetClassObject"));
    Create addr = (void *)GetProcAddress(a, "DirectPlay8AddressCreate");
    Create lobby = (void *)GetProcAddress(b, "DirectPlay8LobbyCreate");
    CHECK(addr && lobby);
    CHECK(!verify(addr, &address));
    CHECK(!verify(lobby, &lobby_client));
    CHECK(!verify(lobby, &lobbied_app));
    CHECK(FreeLibrary(a) && FreeLibrary(b) && FreeLibrary(net));
    puts("PASS directplay_factories");
    return 0;
}
