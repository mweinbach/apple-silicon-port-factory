// Save and load a detached application error snapshot through Win64 SIZE_T slots.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcasync.h>
#define GET(fn) __typeof__(&fn) p##fn = (void *)GetProcAddress(rpc, #fn); CHECK(p##fn)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc = LoadLibraryA("rpcrt4.dll");
    CHECK(rpc);
    GET(RpcErrorClearInformation);
    GET(RpcErrorAddRecord);
    GET(RpcErrorStartEnumeration);
    GET(RpcErrorSaveErrorInfo);
    GET(RpcErrorLoadErrorInfo);
    GET(RpcErrorGetNextRecord);
    GET(RpcErrorGetNumberOfRecords);
    GET(RpcErrorEndEnumeration);
    RPC_ERROR_ENUM_HANDLE handle;
    RPC_EXTENDED_ERROR_INFO info = {.Version = RPC_EEINFO_VERSION, .Status = 31};
    pRpcErrorClearInformation();
    CHECK(!pRpcErrorAddRecord(&info));
    info.Status = 99;
    info.NumberOfParameters = 2;
    info.Parameters[0].ParameterType = eeptUnicodeString;
    info.Parameters[0].u.UnicodeString = L"detached";
    info.Parameters[1].ParameterType = eeptPointerVal;
    info.Parameters[1].u.PVal = 0x1122334455667788ULL;
    CHECK(!pRpcErrorAddRecord(&info));
    CHECK(!pRpcErrorStartEnumeration(&handle));
    void *blob = NULL;
    size_t size = SIZE_MAX;
    CHECK(pRpcErrorSaveErrorInfo(&handle, NULL, &size) == RPC_S_INVALID_ARG && size == SIZE_MAX);
    CHECK(!pRpcErrorSaveErrorInfo(&handle, &blob, &size) && blob && size && size < (1ULL << 32));
    CHECK(!pRpcErrorEndEnumeration(&handle));
    pRpcErrorClearInformation();
    BYTE raw[26];
    memset(raw, 0xa5, sizeof(raw));
    RPC_ERROR_ENUM_HANDLE *slot = (void *)(raw + 1);
    CHECK(pRpcErrorLoadErrorInfo(blob, size | (1ULL << 32), slot) == RPC_S_INVALID_ARG);
    CHECK(pRpcErrorLoadErrorInfo(blob, size - 1, slot) == RPC_S_INVALID_ARG);
    for (size_t i = 0; i < sizeof(raw); ++i) CHECK(raw[i] == 0xa5);
    CHECK(!pRpcErrorLoadErrorInfo(blob, size, slot));
    CHECK(HeapFree(GetProcessHeap(), 0, blob));
    int count = 0;
    CHECK(!pRpcErrorGetNumberOfRecords(slot, &count) && count == 2);
    RPC_EXTENDED_ERROR_INFO out = {.Version = RPC_EEINFO_VERSION, .NumberOfParameters = 4};
    CHECK(!pRpcErrorGetNextRecord(slot, FALSE, &out) && out.Status == 99 && out.NumberOfParameters == 2);
    CHECK(!wcscmp(out.Parameters[0].u.UnicodeString, L"detached"));
    CHECK(out.Parameters[1].u.PVal == 0x1122334455667788ULL);
    CHECK(!pRpcErrorGetNextRecord(slot, FALSE, &out) && out.Status == 31 && !out.NumberOfParameters);
    CHECK(!pRpcErrorEndEnumeration(slot) && raw[0] == 0xa5 && raw[25] == 0xa5);
    CHECK(FreeLibrary(rpc));
    puts("PASS rpc_error_blob");
    return 0;
}
