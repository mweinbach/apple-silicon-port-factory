// In-process COM/OLE/OLEAUT helpers from the Wine 12 exception pass.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oaidl.h>
#include <string.h>

typedef ULONG(WINAPI *wdtp_size64_fn)(const ULONG *, ULONG, ULONG, IUnknown *, REFIID);
typedef unsigned char *(WINAPI *wdtp_marshal64_fn)(const ULONG *, ULONG, unsigned char *, IUnknown *, REFIID);
typedef unsigned char *(WINAPI *wdtp_unmarshal64_fn)(const ULONG *, unsigned char *, IUnknown **, REFIID);
typedef void(WINAPI *wdtp_free64_fn)(IUnknown *);
typedef HRESULT(WINAPI *allow_clsid_fn)(REFCLSID);
typedef HRESULT(WINAPI *sys_sd_fn)(DWORD, PSECURITY_DESCRIPTOR *);
typedef BOOL(WINAPI *valid_in_fn)(const void *, UINT);
typedef BOOL(WINAPI *valid_out_fn)(void *, UINT);
typedef BOOL(WINAPI *valid_iid_fn)(REFIID);
typedef HRESULT(WINAPI *open_or_create_fn)(IStorage *, LPCWSTR, IStream **);
typedef HRESULT(WINAPI *get_doc_bit_fn)(IStorage *);
typedef HRESULT(WINAPI *set_doc_bit_fn)(IStorage *, BOOL);
typedef HRESULT(WINAPI *write_str_fn)(IStream *, LPCWSTR);
typedef HRESULT(WINAPI *read_str_fn)(IStream *, LPWSTR *);
typedef HRESULT(WINAPI *oa_create_tlb2_fn)(SYSKIND, LPCOLESTR, ICreateTypeLib2 **);
typedef HRESULT(WINAPI *co_init_fn)(void *, DWORD);
typedef void(WINAPI *co_uninit_fn)(void);
typedef HRESULT(WINAPI *create_stream_fn)(HGLOBAL, BOOL, IStream **);
typedef HRESULT(WINAPI *stg_create_fn)(LPCWSTR, DWORD, DWORD, IStorage **);
typedef HRESULT(WINAPI *set_convert_fn)(IStorage *, BOOL);
typedef HRESULT(WINAPI *get_convert_fn)(IStorage *);
typedef void(WINAPI *task_free_fn)(void *);
typedef BOOL(WINAPI *valid_sd_fn)(PSECURITY_DESCRIPTOR);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE combase = LoadLibraryW(L"combase.dll");
    HMODULE ole32 = LoadLibraryW(L"ole32.dll");
    HMODULE oleaut32 = LoadLibraryW(L"oleaut32.dll");
    HMODULE advapi32 = LoadLibraryW(L"advapi32.dll");
    CHECK(combase && ole32 && oleaut32 && advapi32);

    wdtp_size64_fn pSize64 = (wdtp_size64_fn)(void *)GetProcAddress(combase, "WdtpInterfacePointer_UserSize64");
    wdtp_marshal64_fn pMarshal64 = (wdtp_marshal64_fn)(void *)GetProcAddress(combase, "WdtpInterfacePointer_UserMarshal64");
    wdtp_unmarshal64_fn pUnmarshal64 = (wdtp_unmarshal64_fn)(void *)GetProcAddress(combase, "WdtpInterfacePointer_UserUnmarshal64");
    wdtp_free64_fn pFree64 = (wdtp_free64_fn)(void *)GetProcAddress(combase, "WdtpInterfacePointer_UserFree64");
    allow_clsid_fn pAllow = (allow_clsid_fn)(void *)GetProcAddress(combase, "CoAllowUnmarshalerCLSID");
    sys_sd_fn pSysSd = (sys_sd_fn)(void *)GetProcAddress(combase, "CoGetSystemSecurityPermissions");
    CHECK(pSize64 && pMarshal64 && pUnmarshal64 && pFree64 && pAllow && pSysSd);
    CHECK(GetProcAddress(combase, "RoFailFastWithErrorContextInternal") != NULL);

    valid_in_fn pValidIn = (valid_in_fn)(void *)GetProcAddress(ole32, "IsValidPtrIn");
    valid_out_fn pValidOut = (valid_out_fn)(void *)GetProcAddress(ole32, "IsValidPtrOut");
    valid_iid_fn pValidIid = (valid_iid_fn)(void *)GetProcAddress(ole32, "IsValidIid");
    open_or_create_fn pOpenCreate = (open_or_create_fn)(void *)GetProcAddress(ole32, "OpenOrCreateStream");
    get_doc_bit_fn pGetDoc = (get_doc_bit_fn)(void *)GetProcAddress(ole32, "GetDocumentBitStg");
    set_doc_bit_fn pSetDoc = (set_doc_bit_fn)(void *)GetProcAddress(ole32, "SetDocumentBitStg");
    write_str_fn pWriteStr = (write_str_fn)(void *)GetProcAddress(ole32, "WriteStringStream");
    read_str_fn pReadStr = (read_str_fn)(void *)GetProcAddress(ole32, "ReadStringStream");
    CHECK(pValidIn && pValidOut && pValidIid && pOpenCreate && pGetDoc && pSetDoc && pWriteStr && pReadStr);

    oa_create_tlb2_fn pOaTlbByName = (oa_create_tlb2_fn)(void *)GetProcAddress(oleaut32, "OACreateTypeLib2");
    oa_create_tlb2_fn pOaTlbByOrd = (oa_create_tlb2_fn)(void *)GetProcAddress(oleaut32, MAKEINTRESOURCEA(144));
    CHECK(pOaTlbByName && pOaTlbByName == pOaTlbByOrd);

    co_init_fn pInit = (co_init_fn)(void *)GetProcAddress(combase, "CoInitializeEx");
    co_uninit_fn pUninit = (co_uninit_fn)(void *)GetProcAddress(combase, "CoUninitialize");
    create_stream_fn pCreateStm = (create_stream_fn)(void *)GetProcAddress(ole32, "CreateStreamOnHGlobal");
    stg_create_fn pCreateDoc = (stg_create_fn)(void *)GetProcAddress(ole32, "StgCreateDocfile");
    set_convert_fn pSetConvert = (set_convert_fn)(void *)GetProcAddress(ole32, "SetConvertStg");
    get_convert_fn pGetConvert = (get_convert_fn)(void *)GetProcAddress(ole32, "GetConvertStg");
    task_free_fn pTaskFree = (task_free_fn)(void *)GetProcAddress(ole32, "CoTaskMemFree");
    valid_sd_fn pValidSd = (valid_sd_fn)(void *)GetProcAddress(advapi32, "IsValidSecurityDescriptor");
    CHECK(pInit && pUninit && pCreateStm && pCreateDoc && pSetConvert && pGetConvert && pTaskFree && pValidSd);

    // 1. CoAllowUnmarshalerCLSID & CoGetSystemSecurityPermissions
    CHECK(pAllow(NULL) == E_INVALIDARG);
    BYTE raw_guid[18];
    memset(raw_guid, 0x55, sizeof(raw_guid));
    GUID test_clsid = {0x11223344, 0x5566, 0x7788, {0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x01}};
    memcpy(raw_guid + 1, &test_clsid, sizeof(GUID));
    CHECK(pAllow((const GUID *)(raw_guid + 1)) == S_OK);
    CHECK(pAllow((const GUID *)(raw_guid + 1)) == S_OK);
    CHECK(raw_guid[0] == 0x55 && raw_guid[17] == 0x55);

    CHECK(pSysSd(0, NULL) == E_INVALIDARG);
    BYTE raw_sd[10];
    memset(raw_sd, 0xa5, sizeof(raw_sd));
    PSECURITY_DESCRIPTOR *sd_slot = (PSECURITY_DESCRIPTOR *)(raw_sd + 1);
    *sd_slot = (PSECURITY_DESCRIPTOR)(ULONG_PTR)0x123;
    CHECK(pSysSd(4, sd_slot) == E_INVALIDARG);
    CHECK(*sd_slot == NULL);
    for (DWORD kind = 0; kind < 4; ++kind) {
        CHECK(pSysSd(kind, sd_slot) == S_OK);
        PSECURITY_DESCRIPTOR sd = *sd_slot;
        CHECK(sd != NULL && pValidSd(sd));
        CHECK(LocalFree(sd) == NULL);
    }
    CHECK(raw_sd[0] == 0xa5 && raw_sd[9] == 0xa5);

    // 2. IsValidPtrIn / IsValidPtrOut / IsValidIid
    BYTE buf[24] = {0};
    CHECK(pValidIn(NULL, 0) == TRUE);
    CHECK(pValidIn(NULL, 1) == FALSE);
    CHECK(pValidIn(buf + 1, 16) == TRUE);
    CHECK(pValidIn((const void *)(ULONG_PTR)1, 4) == FALSE);
    CHECK(pValidOut(NULL, 0) == FALSE);
    CHECK(pValidOut(NULL, 4) == FALSE);
    CHECK(pValidOut(buf + 1, 16) == TRUE);
    CHECK(pValidOut((void *)(ULONG_PTR)1, 4) == FALSE);
    CHECK(pValidIid(NULL) == FALSE);
    CHECK(pValidIid((const GUID *)(ULONG_PTR)1) == FALSE);
    CHECK(pValidIid((const GUID *)(buf + 1)) == TRUE);

    // 3. WdtpInterfacePointer_UserSize64 / Marshal64 / Unmarshal64
    CHECK(pInit(NULL, COINIT_APARTMENTTHREADED) == S_OK);
    IStream *mem = NULL;
    CHECK(pCreateStm(NULL, TRUE, &mem) == S_OK && mem);
    ULONG flags = MSHCTX_INPROC;
    ULONG sz = pSize64(&flags, MSHCTX_INPROC, 1, (IUnknown *)mem, &IID_IStream);
    CHECK(sz > 20);
    CHECK(pSize64(&flags, MSHCTX_INPROC, 7, NULL, &IID_IStream) == 7);
    UINT64 wire[32];
    memset(wire, 0xcc, sizeof(wire));
    unsigned char *base = (unsigned char *)wire;
    unsigned char *end = pMarshal64(&flags, MSHCTX_INPROC, base + 1, (IUnknown *)mem, &IID_IStream);
    CHECK(end == base + sz);
    CHECK(*(UINT64 *)(base + 8) == (UINT64)(*(ULONG *)(base + 16)));
    BYTE out_raw[10];
    memset(out_raw, 0x33, sizeof(out_raw));
    IUnknown **out_unk = (IUnknown **)(out_raw + 1);
    *out_unk = NULL;
    unsigned char *end2 = pUnmarshal64(&flags, base + 1, out_unk, &IID_IStream);
    CHECK(end2 == end && *out_unk != NULL);
    CHECK(out_raw[0] == 0x33 && out_raw[9] == 0x33);
    pFree64(*out_unk);
    mem->lpVtbl->Release(mem);

    // 4. GetDocumentBitStg / SetDocumentBitStg / OpenOrCreateStream / Read&WriteStringStream
    IStorage *stg = NULL;
    CHECK(pCreateDoc(NULL, STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE | STGM_DELETEONRELEASE, 0, &stg) == S_OK && stg);
    CHECK(pGetDoc(NULL) == E_INVALIDARG);
    CHECK(pGetDoc(stg) == S_FALSE);
    CHECK(pSetConvert(stg, TRUE) == S_OK);
    CHECK(pSetDoc(stg, TRUE) == S_OK);
    CHECK(pGetDoc(stg) == S_OK && pGetConvert(stg) == S_OK);
    CHECK(pSetDoc(stg, FALSE) == S_OK);
    CHECK(pGetDoc(stg) == S_FALSE && pGetConvert(stg) == S_OK);

    IStream *stm = NULL;
    CHECK(pOpenCreate(NULL, L"Text", &stm) == E_INVALIDARG);
    CHECK(pOpenCreate(stg, NULL, &stm) == STG_E_INVALIDNAME);
    CHECK(pOpenCreate(stg, L"Text", NULL) == E_POINTER);
    CHECK(pOpenCreate(stg, L"Text", &stm) == S_OK && stm);
    CHECK(pWriteStr(stm, L"PortFactory") == S_OK);
    CHECK(pWriteStr(stm, NULL) == S_OK);
    stm->lpVtbl->Release(stm);
    stm = NULL;

    CHECK(pOpenCreate(stg, L"Text", &stm) == S_OK && stm);
    LPWSTR text = NULL;
    CHECK(pReadStr(stm, &text) == S_OK && text != NULL);
    CHECK(wcscmp(text, L"PortFactory") == 0);
    pTaskFree(text);
    text = (LPWSTR)(ULONG_PTR)1;
    CHECK(pReadStr(stm, &text) == S_OK && text == NULL);
    CHECK(pReadStr(stm, &text) == STG_E_READFAULT);
    stm->lpVtbl->Release(stm);
    stg->lpVtbl->Release(stg);

    // 5. OACreateTypeLib2 (ordinal 144)
    ICreateTypeLib2 *tlb = NULL;
    CHECK(pOaTlbByOrd(SYS_WIN64, NULL, &tlb) == E_INVALIDARG);
    CHECK(pOaTlbByOrd(SYS_WIN64, L"C:\\oa_wine_test.tlb", &tlb) == S_OK && tlb != NULL);
    tlb->lpVtbl->Release(tlb);

    pUninit();
    puts("PASS com");
    return 0;
}
