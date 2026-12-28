
#define COBJMACROS
#define CINTERFACE
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <objbase.h>
#include <dxgi.h>
#include <stdio.h>

static const GUID MY_IID_IDXGIFactory1 =
    {0x770aae78, 0xf26f, 0x4dba, {0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87}};
static const GUID UNKNOWN_CLSID =
    {0xdeadbeef, 0x1111, 0x2222, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}};
static const GUID BOGUS_IID =
    {0xcafebabe, 0x1111, 0x2222, {0x33, 0x33, 0x44, 0x44, 0x55, 0x55, 0x66, 0x66}};

#define CHECK(cond, msg) do { if (!(cond)) { fprintf(stderr, "FAIL: %s\n", msg); fflush(stderr); return 1; } } while (0)

int main(void) {
    /* 1. Failed GetProcAddress called twice -> warn once. */
    HMODULE k32 = GetModuleHandleA("kernel32.dll");
    CHECK(k32 != NULL, "GetModuleHandleA(kernel32)");
    CHECK(GetProcAddress(k32, "MissingExport_FailLoudly_Test") == NULL, "GetProcAddress #1");
    CHECK(GetLastError() == ERROR_PROC_NOT_FOUND, "GetLastError == ERROR_PROC_NOT_FOUND");
    CHECK(GetProcAddress(k32, "MissingExport_FailLoudly_Test") == NULL, "GetProcAddress #2");

    /* 2. Unknown CLSID in CoCreateInstance called twice -> warn once. */
    CoInitializeEx(NULL, COINIT_MULTITHREADED);
    void *obj = NULL;
    HRESULT hr1 = CoCreateInstance(&UNKNOWN_CLSID, NULL, CLSCTX_INPROC_SERVER, &MY_IID_IDXGIFactory1, &obj);
    HRESULT hr2 = CoCreateInstance(&UNKNOWN_CLSID, NULL, CLSCTX_INPROC_SERVER, &MY_IID_IDXGIFactory1, &obj);
    CHECK(hr1 == REGDB_E_CLASSNOTREG && hr2 == REGDB_E_CLASSNOTREG, "CoCreateInstance unknown CLSID");

    /* 3. Failed QueryInterface on IDXGIFactory7 called twice -> warn once. */
    IDXGIFactory1 *fac = NULL;
    CHECK(SUCCEEDED(CreateDXGIFactory1(&MY_IID_IDXGIFactory1, (void **)&fac)) && fac != NULL, "CreateDXGIFactory1");
    void *bad = NULL;
    HRESULT q1 = IDXGIFactory1_QueryInterface(fac, &BOGUS_IID, &bad);
    HRESULT q2 = IDXGIFactory1_QueryInterface(fac, &BOGUS_IID, &bad);
    CHECK(q1 == E_NOINTERFACE && q2 == E_NOINTERFACE, "QueryInterface bogus IID");

    /* 4. Invoke an unimplemented COM method on IDXGIOutput6 -> numbered ARM64 trap + crash report. */
    IDXGIAdapter *adapter = NULL;
    CHECK(SUCCEEDED(IDXGIFactory1_EnumAdapters(fac, 0, &adapter)) && adapter != NULL, "EnumAdapters(0)");
    IDXGIOutput *output = NULL;
    CHECK(SUCCEEDED(IDXGIAdapter_EnumOutputs(adapter, 0, &output)) && output != NULL, "EnumOutputs(0)");
    DXGI_GAMMA_CONTROL_CAPABILITIES caps;
    IDXGIOutput_GetGammaControlCapabilities(output, &caps);

    /* Never reached. */
    fprintf(stderr, "FAIL: COM trap returned unexpectedly\n");
    return 2;
}
