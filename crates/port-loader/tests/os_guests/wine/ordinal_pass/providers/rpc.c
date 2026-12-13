// In-process RPC/NDR helpers from the Wine 12 exception pass.
#undef _WIN32_WINNT
#include "check.h"
#include <rpc.h>
#include <rpcndr.h>
#include <rpcasync.h>
#include <string.h>

typedef void(RPC_ENTRY *global_mutex_fn)(void);
typedef void *(RPC_ENTRY *bcache_alloc_fn)(unsigned int);
typedef void(RPC_ENTRY *bcache_free_fn)(void *);
typedef RPC_STATUS(RPC_ENTRY *reg_forward_fn)(void *);
typedef RPC_STATUS(RPC_ENTRY *err_records_fn)(RPC_ERROR_ENUM_HANDLE *, int *);
typedef RPC_STATUS(RPC_ENTRY *set_async_fn)(PRPC_MESSAGE, PRPC_ASYNC_STATE);
typedef RPC_STATUS(RPC_ENTRY *inq_dyn_ep_fn)(RPC_BINDING_HANDLE, unsigned char **);
typedef RPC_STATUS(RPC_ENTRY *set_ns_entry_fn)(RPC_BINDING_HANDLE, unsigned long, unsigned char *);
typedef void(RPC_ENTRY *ndr_copy_fn)(void *, const void *, unsigned int);
typedef size_t(RPC_ENTRY *wchar_strlen_fn)(const unsigned short *);
typedef void(RPC_ENTRY *wchar_strcpy_fn)(void *, const unsigned short *);
typedef void(RPC_ENTRY *char_from_fn)(PRPC_MESSAGE, unsigned char *);
typedef void(RPC_ENTRY *char_arr_fn)(PRPC_MESSAGE, unsigned long, unsigned long, unsigned char *);
typedef void(RPC_ENTRY *short_from_fn)(PRPC_MESSAGE, unsigned short *);
typedef void(RPC_ENTRY *short_temp_fn)(unsigned char **, unsigned short *, unsigned long);
typedef void(RPC_ENTRY *short_arr_fn)(PRPC_MESSAGE, unsigned long, unsigned long, unsigned short *);
typedef void(RPC_ENTRY *long_from_fn)(PRPC_MESSAGE, unsigned long *);
typedef void(RPC_ENTRY *long_temp_fn)(unsigned char **, unsigned long *, unsigned long);
typedef void(RPC_ENTRY *long_arr_fn)(PRPC_MESSAGE, unsigned long, unsigned long, unsigned long *);
typedef void(RPC_ENTRY *enum_from_fn)(PRPC_MESSAGE, unsigned long *);
typedef void(RPC_ENTRY *float_from_fn)(PRPC_MESSAGE, void *);
typedef void(RPC_ENTRY *float_arr_fn)(PRPC_MESSAGE, unsigned long, unsigned long, void *);
typedef void(RPC_ENTRY *double_from_fn)(PRPC_MESSAGE, void *);
typedef void(RPC_ENTRY *double_arr_fn)(PRPC_MESSAGE, unsigned long, unsigned long, void *);
typedef void(RPC_ENTRY *pi_size_fn)(PMIDL_STUB_MESSAGE, void *);
typedef void(RPC_ENTRY *pi_marshal_fn)(PMIDL_STUB_MESSAGE, void *);
typedef void(RPC_ENTRY *pi_unmarshal_fn)(PMIDL_STUB_MESSAGE, void **);
typedef void(RPC_ENTRY *pi_init_fn)(PMIDL_STUB_MESSAGE, void **, PFORMAT_STRING);

static RPC_STATUS RPC_ENTRY dummy_forward(
    UUID *iface, RPC_VERSION *ver, UUID *obj, unsigned char *prot, void **ep) {
    (void)iface; (void)ver; (void)obj; (void)prot; (void)ep;
    return RPC_S_OK;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE rpc = LoadLibraryW(L"rpcrt4.dll");
    CHECK(rpc);

    global_mutex_fn pReqMutex = (global_mutex_fn)(void *)GetProcAddress(rpc, "GlobalMutexRequestExternal");
    global_mutex_fn pClrMutex = (global_mutex_fn)(void *)GetProcAddress(rpc, "GlobalMutexClearExternal");
    bcache_alloc_fn pBCacheAlloc = (bcache_alloc_fn)(void *)GetProcAddress(rpc, "I_RpcBCacheAllocate");
    bcache_free_fn pBCacheFree = (bcache_free_fn)(void *)GetProcAddress(rpc, "I_RpcBCacheFree");
    reg_forward_fn pRegForward = (reg_forward_fn)(void *)GetProcAddress(rpc, "I_RpcServerRegisterForwardFunction");
    err_records_fn pErrRecords = (err_records_fn)(void *)GetProcAddress(rpc, "RpcErrorNumberOfRecords");
    set_async_fn pSetAsync = (set_async_fn)(void *)GetProcAddress(rpc, "I_RpcSetAsyncHandle");
    inq_dyn_ep_fn pInqDynEp = (inq_dyn_ep_fn)(void *)GetProcAddress(rpc, "I_RpcBindingInqDynamicEndPoint");
    set_ns_entry_fn pSetNsEntry = (set_ns_entry_fn)(void *)GetProcAddress(rpc, "I_RpcNsBindingSetEntryName");
    CHECK(pReqMutex && pClrMutex && pBCacheAlloc && pBCacheFree && pRegForward);
    CHECK(pErrRecords && pSetAsync && pInqDynEp && pSetNsEntry);

    ndr_copy_fn pNdrCopy = (ndr_copy_fn)(void *)GetProcAddress(rpc, "NDRcopy");
    wchar_strlen_fn pWcsLen = (wchar_strlen_fn)(void *)GetProcAddress(rpc, "MIDL_wchar_strlen");
    wchar_strcpy_fn pWcsCpy = (wchar_strcpy_fn)(void *)GetProcAddress(rpc, "MIDL_wchar_strcpy");
    char_from_fn pCharFrom = (char_from_fn)(void *)GetProcAddress(rpc, "char_from_ndr");
    char_arr_fn pCharArr = (char_arr_fn)(void *)GetProcAddress(rpc, "char_array_from_ndr");
    short_from_fn pShortFrom = (short_from_fn)(void *)GetProcAddress(rpc, "short_from_ndr");
    short_temp_fn pShortTemp = (short_temp_fn)(void *)GetProcAddress(rpc, "short_from_ndr_temp");
    short_arr_fn pShortArr = (short_arr_fn)(void *)GetProcAddress(rpc, "short_array_from_ndr");
    long_from_fn pLongFrom = (long_from_fn)(void *)GetProcAddress(rpc, "long_from_ndr");
    long_temp_fn pLongTemp = (long_temp_fn)(void *)GetProcAddress(rpc, "long_from_ndr_temp");
    long_arr_fn pLongArr = (long_arr_fn)(void *)GetProcAddress(rpc, "long_array_from_ndr");
    enum_from_fn pEnumFrom = (enum_from_fn)(void *)GetProcAddress(rpc, "enum_from_ndr");
    float_from_fn pFloatFrom = (float_from_fn)(void *)GetProcAddress(rpc, "float_from_ndr");
    float_arr_fn pFloatArr = (float_arr_fn)(void *)GetProcAddress(rpc, "float_array_from_ndr");
    double_from_fn pDoubleFrom = (double_from_fn)(void *)GetProcAddress(rpc, "double_from_ndr");
    double_arr_fn pDoubleArr = (double_arr_fn)(void *)GetProcAddress(rpc, "double_array_from_ndr");
    CHECK(pNdrCopy && pWcsLen && pWcsCpy);
    CHECK(pCharFrom && pCharArr && pShortFrom && pShortTemp && pShortArr);
    CHECK(pLongFrom && pLongTemp && pLongArr && pEnumFrom);
    CHECK(pFloatFrom && pFloatArr && pDoubleFrom && pDoubleArr);

    pi_size_fn pPiSize = (pi_size_fn)(void *)GetProcAddress(rpc, "NdrPartialIgnoreClientBufferSize");
    pi_marshal_fn pPiMarshal = (pi_marshal_fn)(void *)GetProcAddress(rpc, "NdrPartialIgnoreClientMarshall");
    pi_unmarshal_fn pPiUnmarshal = (pi_unmarshal_fn)(void *)GetProcAddress(rpc, "NdrPartialIgnoreServerUnmarshall");
    pi_init_fn pPiInit = (pi_init_fn)(void *)GetProcAddress(rpc, "NdrPartialIgnoreServerInitialize");
    CHECK(pPiSize && pPiMarshal && pPiUnmarshal && pPiInit);

    // 1. Global mutex & BCache & forward registration
    pReqMutex();
    pReqMutex();
    pClrMutex();
    pClrMutex();

    void *blk = pBCacheAlloc(64);
    CHECK(blk != NULL);
    memset(blk, 0x5a, 64);
    pBCacheFree(blk);
    pBCacheFree(NULL);

    CHECK(pRegForward((void *)(ULONG_PTR)1) == ERROR_INVALID_PARAMETER);
    CHECK(pRegForward((void *)dummy_forward) == RPC_S_OK);
    CHECK(pRegForward(NULL) == RPC_S_OK);

    // 2. Legacy aliases (extended errors, binding entry name, dynamic endpoint, async handle)
    __typeof__(&RpcErrorAddRecord) pErrAdd = (void *)GetProcAddress(rpc, "RpcErrorAddRecord");
    __typeof__(&RpcErrorStartEnumeration) pErrStart = (void *)GetProcAddress(rpc, "RpcErrorStartEnumeration");
    __typeof__(&RpcErrorEndEnumeration) pErrEnd = (void *)GetProcAddress(rpc, "RpcErrorEndEnumeration");
    __typeof__(&RpcBindingFromStringBindingA) pBindFromStr = (void *)GetProcAddress(rpc, "RpcBindingFromStringBindingA");
    __typeof__(&RpcNsBindingInqEntryNameA) pInqNsEntry = (void *)GetProcAddress(rpc, "RpcNsBindingInqEntryNameA");
    __typeof__(&RpcBindingFree) pBindFree = (void *)GetProcAddress(rpc, "RpcBindingFree");
    __typeof__(&RpcStringFreeA) pStrFree = (void *)GetProcAddress(rpc, "RpcStringFreeA");
    CHECK(pErrAdd && pErrStart && pErrEnd && pBindFromStr && pInqNsEntry && pBindFree && pStrFree);

    RPC_EXTENDED_ERROR_INFO info;
    memset(&info, 0, sizeof(info));
    info.Version = RPC_EEINFO_VERSION;
    info.Status = 0x1234;
    CHECK(pErrAdd(&info) == RPC_S_OK);
    RPC_ERROR_ENUM_HANDLE ehandle;
    CHECK(pErrStart(&ehandle) == RPC_S_OK);
    int nrec = 0;
    CHECK(pErrRecords(&ehandle, &nrec) == RPC_S_OK && nrec >= 1);
    CHECK(pErrEnd(&ehandle) == RPC_S_OK);

    RPC_BINDING_HANDLE b = NULL;
    CHECK(pBindFromStr((RPC_CSTR)"ncalrpc:[wine_rpc]", &b) == RPC_S_OK && b);
    CHECK(pSetNsEntry(b, RPC_C_NS_SYNTAX_DCE, (unsigned char *)"/.:/wine_entry") == RPC_S_OK);
    unsigned char *entry = NULL;
    CHECK(pInqNsEntry(b, RPC_C_NS_SYNTAX_DCE, &entry) == RPC_S_OK && entry);
    CHECK(strcmp((const char *)entry, "/.:/wine_entry") == 0);
    CHECK(pStrFree(&entry) == RPC_S_OK);
    unsigned char *dynep = (unsigned char *)(ULONG_PTR)1;
    CHECK(pInqDynEp(b, &dynep) == RPC_S_OK && dynep == NULL);
    CHECK(pBindFree(&b) == RPC_S_OK);
    CHECK(pSetAsync(NULL, NULL) != RPC_S_OK);

    // 3. NDRcopy & MIDL_wchar_strlen / MIDL_wchar_strcpy
    unsigned char src[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    unsigned char dst[10];
    memset(dst, 0xaa, sizeof(dst));
    pNdrCopy(dst + 1, src + 2, 5);
    CHECK(dst[0] == 0xaa && dst[6] == 0xaa && memcmp(dst + 1, src + 2, 5) == 0);
    const unsigned short wsrc[] = {'N', 'D', 'R', 0};
    CHECK(pWcsLen(wsrc) == 3);
    unsigned char wdst_raw[12];
    memset(wdst_raw, 0x77, sizeof(wdst_raw));
    pWcsCpy(wdst_raw + 1, wsrc);
    CHECK(wdst_raw[0] == 0x77 && wdst_raw[9] == 0x77);
    CHECK(memcmp(wdst_raw + 1, wsrc, sizeof(wsrc)) == 0);

    // 4. DCE NDR1 scalars & arrays (big-endian wire -> little-endian host)
    UINT64 wire_q[8];
    memset(wire_q, 0, sizeof(wire_q));
    unsigned char *wb = (unsigned char *)wire_q;
    wb[0] = 'Z';
    wb[2] = 0x12; wb[3] = 0x34;
    wb[4] = 0x01; wb[5] = 0x02; wb[6] = 0x03; wb[7] = 0x04;
    double d_be = 1.5;
    unsigned char d_bytes[8];
    memcpy(d_bytes, &d_be, 8);
    for (int i = 0; i < 8; ++i) wb[8 + i] = d_bytes[7 - i];
    wb[16] = 0x00; wb[17] = 0x2a;
    float f_be = 2.5f;
    unsigned char f_bytes[4];
    memcpy(f_bytes, &f_be, 4);
    for (int i = 0; i < 4; ++i) wb[20 + i] = f_bytes[3 - i];

    RPC_MESSAGE m;
    memset(&m, 0, sizeof(m));
    m.DataRepresentation = 0x00000000; // ASCII, big-endian, IEEE
    m.Buffer = wb;
    m.BufferLength = sizeof(wire_q);
    unsigned char c_out = 0;
    unsigned short s_out = 0;
    unsigned long l_out = 0, e_out = 0xffffffff;
    float f_out = 0.0f;
    double d_out = 0.0;
    pCharFrom(&m, &c_out);
    pShortFrom(&m, &s_out);
    pLongFrom(&m, &l_out);
    pDoubleFrom(&m, &d_out);
    pEnumFrom(&m, &e_out);
    pFloatFrom(&m, &f_out);
    CHECK(c_out == 'Z' && s_out == 0x1234 && l_out == 0x01020304);
    CHECK(d_out == 1.5 && e_out == 0x002a && f_out == 2.5f);

    unsigned char *cur = wb + 2;
    unsigned short s_tmp = 0;
    unsigned long l_tmp = 0;
    pShortTemp(&cur, &s_tmp, 0x10);
    pLongTemp(&cur, &l_tmp, 0x10);
    CHECK(s_tmp == 0x3412 && l_tmp == 0x04030201);

    m.Buffer = wb;
    unsigned char c_arr[3] = {0x99, 0x99, 0x99};
    pCharArr(&m, 1, 2, c_arr);
    CHECK(c_arr[0] == 0x99 && c_arr[1] == 'Z' && c_arr[2] == 0x99);
    unsigned short s_arr[3] = {0, 0, 0};
    pShortArr(&m, 1, 2, s_arr);
    CHECK(s_arr[1] == 0x1234);
    unsigned long l_arr[3] = {0, 0, 0};
    pLongArr(&m, 1, 2, l_arr);
    CHECK(l_arr[1] == 0x01020304);
    double d_arr[2] = {0.0, 0.0};
    pDoubleArr(&m, 1, 2, d_arr);
    CHECK(d_arr[1] == 1.5);
    m.Buffer = wb + 20;
    float f_arr[2] = {0.0f, 0.0f};
    pFloatArr(&m, 1, 2, f_arr);
    CHECK(f_arr[1] == 2.5f);

    // 5. NdrPartialIgnore* round-trip (NULL + non-NULL out pointer)
    __typeof__(&NdrServerInitialize) pSrvInit = (void *)GetProcAddress(rpc, "NdrServerInitialize");
    __typeof__(&NdrRpcSsDefaultAllocate) pDefAlloc = (void *)GetProcAddress(rpc, "NdrRpcSsDefaultAllocate");
    __typeof__(&NdrRpcSsDefaultFree) pDefFree = (void *)GetProcAddress(rpc, "NdrRpcSsDefaultFree");
    CHECK(pSrvInit && pDefAlloc && pDefFree);

    unsigned char pi_wire[32];
    memset(pi_wire, 0xee, sizeof(pi_wire));
    RPC_MESSAGE pim;
    memset(&pim, 0, sizeof(pim));
    pim.Buffer = pi_wire;
    pim.BufferLength = sizeof(pi_wire);
    MIDL_STUB_MESSAGE stub;
    memset(&stub, 0, sizeof(stub));
    MIDL_STUB_DESC desc;
    memset(&desc, 0, sizeof(desc));
    desc.pfnAllocate = pDefAlloc;
    desc.pfnFree = pDefFree;
    pSrvInit(&pim, &stub, &desc);

    stub.BufferLength = 1;
    pPiSize(&stub, NULL);
    CHECK(stub.BufferLength == 8);
    pPiSize(&stub, (void *)(ULONG_PTR)0x1234);
    CHECK(stub.BufferLength == 12);

    pPiMarshal(&stub, NULL);
    pPiMarshal(&stub, (void *)(ULONG_PTR)0xdeadbeef);
    stub.Buffer = pi_wire;
    void *p_null = (void *)(ULONG_PTR)0x7;
    void *p_some = NULL;
    pPiUnmarshal(&stub, &p_null);
    pPiUnmarshal(&stub, &p_some);
    CHECK(p_null == NULL && p_some != NULL);

    const unsigned char fmt_up_long[4] = {0x12, 0x08, 0x08, 0x5c};
    pPiInit(&stub, &p_null, fmt_up_long);
    pPiInit(&stub, &p_some, fmt_up_long);
    CHECK(p_null == NULL && p_some != NULL && p_some != (void *)(ULONG_PTR)1);
    CHECK(*(ULONG *)p_some == 0);
    pDefFree(p_some);

    puts("PASS rpc");
    return 0;
}
