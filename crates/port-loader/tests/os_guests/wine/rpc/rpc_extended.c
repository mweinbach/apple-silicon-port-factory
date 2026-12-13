// Local extended-error snapshots and process-heap copies.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcasync.h>
#include <stddef.h>
#define FIELD(s, m, n) _Static_assert(offsetof(s, m) == (n), #s "." #m)
_Static_assert(sizeof(RPC_ERROR_ENUM_HANDLE) == 24, "handle");
FIELD(RPC_ERROR_ENUM_HANDLE, Signature, 0);
FIELD(RPC_ERROR_ENUM_HANDLE, CurrentPos, 8);
FIELD(RPC_ERROR_ENUM_HANDLE, Head, 16);
_Static_assert(sizeof(RPC_EE_INFO_PARAM) == 24, "param");
FIELD(RPC_EE_INFO_PARAM, ParameterType, 0);
FIELD(RPC_EE_INFO_PARAM, u, 8);
_Static_assert(sizeof(RPC_EXTENDED_ERROR_INFO) == 152, "info");
FIELD(RPC_EXTENDED_ERROR_INFO, Version, 0);
FIELD(RPC_EXTENDED_ERROR_INFO, ComputerName, 8);
FIELD(RPC_EXTENDED_ERROR_INFO, ProcessID, 16);
FIELD(RPC_EXTENDED_ERROR_INFO, u, 20);
FIELD(RPC_EXTENDED_ERROR_INFO, GeneratingComponent, 36);
FIELD(RPC_EXTENDED_ERROR_INFO, Status, 40);
FIELD(RPC_EXTENDED_ERROR_INFO, DetectionLocation, 44);
FIELD(RPC_EXTENDED_ERROR_INFO, Flags, 46);
FIELD(RPC_EXTENDED_ERROR_INFO, NumberOfParameters, 48);
FIELD(RPC_EXTENDED_ERROR_INFO, Parameters, 56);
#undef FIELD
#define GET(fn)                                               \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(rpc, #fn); \
    CHECK(p##fn)

static int rpc_extended_probe(void) {
    HMODULE rpc = LoadLibraryA("rpcrt4.dll");
    CHECK(rpc);
    GET(RpcErrorAddRecord);
    GET(RpcErrorClearInformation);
    GET(RpcErrorStartEnumeration);
    GET(RpcErrorGetNumberOfRecords);
    GET(RpcErrorGetNextRecord);
    GET(RpcErrorResetEnumeration);
    GET(RpcErrorEndEnumeration);

    BYTE handle_bytes[26];
    memset(handle_bytes, 0xa5, sizeof(handle_bytes));
    RPC_ERROR_ENUM_HANDLE *slot = (RPC_ERROR_ENUM_HANDLE *)(handle_bytes + 1);
    pRpcErrorClearInformation();
    CHECK(pRpcErrorStartEnumeration(slot) == RPC_S_ENTRY_NOT_FOUND);
    RPC_EXTENDED_ERROR_INFO in = {.Version = RPC_EEINFO_VERSION, .Status = 111};
    in.ProcessID = 123;
    CHECK(pRpcErrorAddRecord(&in) == RPC_S_INVALID_ARG);
    in.ProcessID = 0;
    CHECK(pRpcErrorAddRecord(&in) == RPC_S_OK);
    char text[] = "detail";
    WCHAR message[] = L"message";
    in.Status = 222;
    in.NumberOfParameters = 4;
    in.Parameters[0].ParameterType = eeptAnsiString;
    in.Parameters[0].u.AnsiString = text;
    in.Parameters[1].ParameterType = eeptUnicodeString;
    in.Parameters[1].u.UnicodeString = message;
    in.Parameters[2].ParameterType = eeptPointerVal;
    in.Parameters[2].u.PVal = 0x11223344aabbccddULL;
    in.Parameters[3].ParameterType = eeptShortVal;
    in.Parameters[3].u.SVal = -17;
    CHECK(pRpcErrorAddRecord(&in) == RPC_S_OK);
    text[0] = 0;
    message[0] = 0;
    CHECK(pRpcErrorStartEnumeration(slot) == RPC_S_OK);
    pRpcErrorClearInformation();
    RPC_ERROR_ENUM_HANDLE other;
    CHECK(pRpcErrorStartEnumeration(&other) == RPC_S_ENTRY_NOT_FOUND);
    int count = -1;
    CHECK(pRpcErrorGetNumberOfRecords(slot, &count) == RPC_S_OK && count == 2);
    RPC_EXTENDED_ERROR_INFO out = {.Version = RPC_EEINFO_VERSION, .NumberOfParameters = 3};
    CHECK(pRpcErrorGetNextRecord(slot, FALSE, &out) == RPC_S_BUFFER_TOO_SMALL);
    out.NumberOfParameters = MaxNumberOfEEInfoParams;
    out.Flags = EEInfoUseFileTime;
    CHECK(pRpcErrorGetNextRecord(slot, FALSE, &out) == RPC_S_OK);
    CHECK(out.Status == 222 && out.NumberOfParameters == 4);
    CHECK(out.ProcessID == GetCurrentProcessId() && out.ComputerName == NULL);
    CHECK(out.u.FileTime.dwHighDateTime != 0 && out.GeneratingComponent == 1);
    CHECK(out.Parameters[0].ParameterType == eeptAnsiString);
    CHECK(out.Parameters[1].ParameterType == eeptUnicodeString);
    CHECK(out.Parameters[2].ParameterType == eeptPointerVal);
    CHECK(out.Parameters[2].u.PVal == 0x11223344aabbccddULL);
    CHECK(out.Parameters[3].ParameterType == eeptShortVal && out.Parameters[3].u.SVal == -17);
    char *borrowed_a = out.Parameters[0].u.AnsiString;
    WCHAR *borrowed_w = out.Parameters[1].u.UnicodeString;
    out.Flags = 0;
    CHECK(pRpcErrorGetNextRecord(slot, FALSE, &out) == RPC_S_OK);
    CHECK(out.Status == 111 && out.NumberOfParameters == 0 && out.u.SystemTime.wYear >= 1601);
    CHECK(pRpcErrorGetNextRecord(slot, FALSE, &out) == RPC_S_ENTRY_NOT_FOUND);
    CHECK(pRpcErrorGetNumberOfRecords(slot, &count) == RPC_S_OK && count == 2);
    CHECK(pRpcErrorResetEnumeration(slot) == RPC_S_OK);
    CHECK(!strcmp(borrowed_a, "detail") && !wcscmp(borrowed_w, L"message"));
    out.NumberOfParameters = MaxNumberOfEEInfoParams;
    CHECK(pRpcErrorGetNextRecord(slot, TRUE, &out) == RPC_S_OK && out.Status == 222);
    char *owned_a = out.Parameters[0].u.AnsiString;
    WCHAR *owned_w = out.Parameters[1].u.UnicodeString;
    CHECK(owned_a != borrowed_a && owned_w != borrowed_w);
    CHECK(pRpcErrorEndEnumeration(slot) == RPC_S_OK);
    CHECK(handle_bytes[0] == 0xa5 && handle_bytes[25] == 0xa5);
    for (int i = 1; i <= 24; ++i)
        CHECK(handle_bytes[i] == 0);
    CHECK(pRpcErrorResetEnumeration(slot) == RPC_S_INVALID_ARG);
    CHECK(!strcmp(owned_a, "detail") && !wcscmp(owned_w, L"message"));
    CHECK(HeapFree(GetProcessHeap(), 0, owned_a));
    CHECK(HeapFree(GetProcessHeap(), 0, owned_w));
    CHECK(FreeLibrary(rpc));
    return 0;
}
#undef GET

int main(void) {
    CHECK(rpc_extended_probe() == 0);
    puts("PASS rpc_extended");
    return 0;
}
