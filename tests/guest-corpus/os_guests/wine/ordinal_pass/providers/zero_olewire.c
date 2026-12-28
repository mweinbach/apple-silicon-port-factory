// Win64 guest verification for oleaut32.dll legacy MIDL [represent_as]
// User* wire-conversion exports (ordinals 380-399): UserHWND_*, UserBSTR_*,
// UserVARIANT_*, UserEXCEPINFO_*, and UserMSG_*.
#undef _WIN32_WINNT
#include "check.h"
#include <objbase.h>
#include <oaidl.h>
#include <stddef.h>

_Static_assert(sizeof(RemotableHandle) == 8, "Win64 RemotableHandle size");
_Static_assert(offsetof(FLAGGED_WORD_BLOB, asData) == 8, "FLAGGED_WORD_BLOB asData offset");
_Static_assert(sizeof(VARIANT) == 24, "Win64 VARIANT size");
_Static_assert(sizeof(EXCEPINFO) == 64, "Win64 EXCEPINFO size");
_Static_assert(offsetof(EXCEPINFO, bstrSource) == 8, "EXCEPINFO bstrSource offset");
_Static_assert(offsetof(EXCEPINFO, pfnDeferredFillIn) == 48, "EXCEPINFO pfnDeferredFillIn offset");
_Static_assert(offsetof(EXCEPINFO, scode) == 56, "EXCEPINFO scode offset");
_Static_assert(sizeof(MSG) == 48, "Win64 MSG size");
_Static_assert(offsetof(MSG, message) == 8, "MSG message offset");
_Static_assert(offsetof(MSG, wParam) == 16, "MSG wParam offset");
_Static_assert(offsetof(MSG, lParam) == 24, "MSG lParam offset");
_Static_assert(offsetof(MSG, time) == 32, "MSG time offset");
_Static_assert(offsetof(MSG, pt) == 36, "MSG pt offset");

#ifndef RPC_X_BAD_STUB_DATA
#define RPC_X_BAD_STUB_DATA 1783UL
#endif
#ifndef RPC_S_INVALID_BOUND
#define RPC_S_INVALID_BOUND 1734UL
#endif
#ifndef RPC_S_CANNOT_SUPPORT
#define RPC_S_CANNOT_SUPPORT 1764UL
#endif

typedef struct {
    WORD wCode;
    WORD wReserved;
    FLAGGED_WORD_BLOB *bstrSource;
    FLAGGED_WORD_BLOB *bstrDescription;
    FLAGGED_WORD_BLOB *bstrHelpFile;
    DWORD dwHelpContext;
    ULONG_PTR pvReserved;
    ULONG_PTR pfnDeferredFillIn;
    SCODE scode;
} WireExcepInfo;

typedef struct {
    RemotableHandle hwnd;
    UINT message;
    WPARAM wParam;
    LPARAM lParam;
    DWORD time;
    POINT pt;
} WireMsg;

_Static_assert(sizeof(WireExcepInfo) == 64, "WireExcepInfo size");
_Static_assert(sizeof(WireMsg) == 48, "WireMsg size");

typedef void (WINAPI *from_local_fn)(void *, void **);
typedef void (WINAPI *to_local_fn)(const void *, void *);
typedef void (WINAPI *free_inst_fn)(void *);
typedef void (WINAPI *free_local_fn)(void *);

typedef BSTR (WINAPI *sys_alloc_fn)(const OLECHAR *);
typedef BSTR (WINAPI *sys_alloc_len_fn)(const OLECHAR *, UINT);
typedef BSTR (WINAPI *sys_alloc_byte_len_fn)(LPCSTR, UINT);
typedef void (WINAPI *sys_free_fn)(BSTR);
typedef UINT (WINAPI *sys_len_fn)(BSTR);
typedef UINT (WINAPI *sys_byte_len_fn)(BSTR);
typedef void (WINAPI *variant_init_fn)(VARIANT *);
typedef SAFEARRAY *(WINAPI *sa_create_vec_fn)(VARTYPE, LONG, ULONG);
typedef HRESULT (WINAPI *sa_access_fn)(SAFEARRAY *, void **);
typedef HRESULT (WINAPI *sa_unaccess_fn)(SAFEARRAY *);
typedef HRESULT (WINAPI *co_init_fn)(void *, DWORD);
typedef void (WINAPI *co_uninit_fn)(void);
typedef HRESULT (WINAPI *create_stream_fn)(HGLOBAL, BOOL, IStream **);

static sys_alloc_fn pSysAllocString;

static volatile DWORD expected_exc;
static void *volatile caught_addr;

static LONG CALLBACK catch_rpc_exc(EXCEPTION_POINTERS *ep) {
    if (expected_exc && ep->ExceptionRecord->ExceptionCode == expected_exc) {
        caught_addr = ep->ExceptionRecord->ExceptionAddress;
        expected_exc = 0;
        return EXCEPTION_CONTINUE_EXECUTION;
    }
    return EXCEPTION_CONTINUE_SEARCH;
}

#define EXPECT_EXC(fn, code, call_expr) do { \
    expected_exc = (code); \
    caught_addr = NULL; \
    call_expr; \
    CHECK(expected_exc == 0 && caught_addr == (void *)(fn)); \
} while (0)

static int deferred_calls;

static HRESULT WINAPI deferred_fill_ok(EXCEPINFO *ei) {
    deferred_calls++;
    ei->wCode = 1042;
    ei->bstrDescription = pSysAllocString(L"Deferred description");
    ei->dwHelpContext = 9001;
    ei->scode = DISP_E_EXCEPTION;
    ei->pfnDeferredFillIn = NULL;
    return S_OK;
}

static HRESULT WINAPI deferred_fill_fail(EXCEPINFO *ei) {
    (void)ei;
    deferred_calls++;
    return E_FAIL;
}

static FARPROC resolve_pair(HMODULE mod, const char *name, WORD ord) {
    FARPROC by_name = GetProcAddress(mod, name);
    FARPROC by_ord = GetProcAddress(mod, MAKEINTRESOURCEA(ord));
    if (!by_name || by_name != by_ord) return NULL;
    return by_name;
}

int main(void) {
    HMODULE oa = LoadLibraryA("oleaut32.dll");
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(oa && ole);

    // Resolve all 20 User* providers by name and ordinal 380-399.
    from_local_fn pHwndFrom = (from_local_fn)(void *)resolve_pair(oa, "UserHWND_from_local", 380);
    to_local_fn pHwndTo = (to_local_fn)(void *)resolve_pair(oa, "UserHWND_to_local", 381);
    free_inst_fn pHwndFreeInst = (free_inst_fn)(void *)resolve_pair(oa, "UserHWND_free_inst", 382);
    free_local_fn pHwndFreeLocal = (free_local_fn)(void *)resolve_pair(oa, "UserHWND_free_local", 383);

    from_local_fn pBstrFrom = (from_local_fn)(void *)resolve_pair(oa, "UserBSTR_from_local", 384);
    to_local_fn pBstrTo = (to_local_fn)(void *)resolve_pair(oa, "UserBSTR_to_local", 385);
    free_inst_fn pBstrFreeInst = (free_inst_fn)(void *)resolve_pair(oa, "UserBSTR_free_inst", 386);
    free_local_fn pBstrFreeLocal = (free_local_fn)(void *)resolve_pair(oa, "UserBSTR_free_local", 387);

    from_local_fn pVarFrom = (from_local_fn)(void *)resolve_pair(oa, "UserVARIANT_from_local", 388);
    to_local_fn pVarTo = (to_local_fn)(void *)resolve_pair(oa, "UserVARIANT_to_local", 389);
    free_inst_fn pVarFreeInst = (free_inst_fn)(void *)resolve_pair(oa, "UserVARIANT_free_inst", 390);
    free_local_fn pVarFreeLocal = (free_local_fn)(void *)resolve_pair(oa, "UserVARIANT_free_local", 391);

    from_local_fn pExFrom = (from_local_fn)(void *)resolve_pair(oa, "UserEXCEPINFO_from_local", 392);
    to_local_fn pExTo = (to_local_fn)(void *)resolve_pair(oa, "UserEXCEPINFO_to_local", 393);
    free_inst_fn pExFreeInst = (free_inst_fn)(void *)resolve_pair(oa, "UserEXCEPINFO_free_inst", 394);
    free_local_fn pExFreeLocal = (free_local_fn)(void *)resolve_pair(oa, "UserEXCEPINFO_free_local", 395);

    from_local_fn pMsgFrom = (from_local_fn)(void *)resolve_pair(oa, "UserMSG_from_local", 396);
    to_local_fn pMsgTo = (to_local_fn)(void *)resolve_pair(oa, "UserMSG_to_local", 397);
    free_inst_fn pMsgFreeInst = (free_inst_fn)(void *)resolve_pair(oa, "UserMSG_free_inst", 398);
    free_local_fn pMsgFreeLocal = (free_local_fn)(void *)resolve_pair(oa, "UserMSG_free_local", 399);

    CHECK(pHwndFrom && pHwndTo && pHwndFreeInst && pHwndFreeLocal);
    CHECK(pBstrFrom && pBstrTo && pBstrFreeInst && pBstrFreeLocal);
    CHECK(pVarFrom && pVarTo && pVarFreeInst && pVarFreeLocal);
    CHECK(pExFrom && pExTo && pExFreeInst && pExFreeLocal);
    CHECK(pMsgFrom && pMsgTo && pMsgFreeInst && pMsgFreeLocal);

    // Helper automation/COM exports via GetProcAddress (no extra import libs).
    pSysAllocString = (sys_alloc_fn)(void *)GetProcAddress(oa, "SysAllocString");
    sys_alloc_len_fn pSysAllocStringLen = (sys_alloc_len_fn)(void *)GetProcAddress(oa, "SysAllocStringLen");
    sys_alloc_byte_len_fn pSysAllocStringByteLen = (sys_alloc_byte_len_fn)(void *)GetProcAddress(oa, "SysAllocStringByteLen");
    sys_free_fn pSysFreeString = (sys_free_fn)(void *)GetProcAddress(oa, "SysFreeString");
    sys_len_fn pSysStringLen = (sys_len_fn)(void *)GetProcAddress(oa, "SysStringLen");
    sys_byte_len_fn pSysStringByteLen = (sys_byte_len_fn)(void *)GetProcAddress(oa, "SysStringByteLen");
    variant_init_fn pVariantInit = (variant_init_fn)(void *)GetProcAddress(oa, "VariantInit");
    sa_create_vec_fn pSafeArrayCreateVector = (sa_create_vec_fn)(void *)GetProcAddress(oa, "SafeArrayCreateVector");
    sa_access_fn pSafeArrayAccessData = (sa_access_fn)(void *)GetProcAddress(oa, "SafeArrayAccessData");
    sa_unaccess_fn pSafeArrayUnaccessData = (sa_unaccess_fn)(void *)GetProcAddress(oa, "SafeArrayUnaccessData");
    co_init_fn pCoInitializeEx = (co_init_fn)(void *)GetProcAddress(ole, "CoInitializeEx");
    co_uninit_fn pCoUninitialize = (co_uninit_fn)(void *)GetProcAddress(ole, "CoUninitialize");
    create_stream_fn pCreateStreamOnHGlobal = (create_stream_fn)(void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    CHECK(pSysAllocString && pSysAllocStringLen && pSysAllocStringByteLen && pSysFreeString);
    CHECK(pSysStringLen && pSysStringByteLen && pVariantInit);
    CHECK(pSafeArrayCreateVector && pSafeArrayAccessData && pSafeArrayUnaccessData);
    CHECK(pCoInitializeEx && pCoUninitialize && pCreateStreamOnHGlobal);

    PVOID veh = AddVectoredExceptionHandler(1, catch_rpc_exc);
    CHECK(veh != NULL);

    // -----------------------------------------------------------------------
    // 1. UserHWND_* (ordinals 380-383)
    // -----------------------------------------------------------------------
    {
        BYTE in_buf[10], ptr_buf[10], out_buf[10], wire_unaligned[10];
        memset(in_buf, 0xa5, sizeof(in_buf));
        memset(ptr_buf, 0x5a, sizeof(ptr_buf));
        memset(out_buf, 0x3c, sizeof(out_buf));
        memset(wire_unaligned, 0xee, sizeof(wire_unaligned));

        HWND h_in = (HWND)(INT_PTR)-1; // HWND_TOPMOST (sign-extended)
        memcpy(in_buf + 1, &h_in, sizeof(HWND));
        void *wire = (void *)(ULONG_PTR)0xdead;
        memcpy(ptr_buf + 1, &wire, sizeof(wire));

        pHwndFrom(in_buf + 1, (void **)(ptr_buf + 1));
        memcpy(&wire, ptr_buf + 1, sizeof(wire));
        CHECK(wire != NULL);

        RemotableHandle rh;
        memcpy(&rh, wire, sizeof(rh));
        CHECK(rh.fContext == WDT_INPROC_CALL && rh.u.hInproc == -1);

        memcpy(wire_unaligned + 1, wire, sizeof(RemotableHandle));
        pHwndTo(wire_unaligned + 1, out_buf + 1);
        HWND h_out = NULL;
        memcpy(&h_out, out_buf + 1, sizeof(HWND));
        CHECK(h_out == h_in);

        pHwndFreeLocal(out_buf + 1);
        pHwndFreeInst(wire);
        pHwndFreeInst(NULL);
        pHwndFreeLocal(NULL);
        CHECK(in_buf[0] == 0xa5 && in_buf[9] == 0xa5);
        CHECK(ptr_buf[0] == 0x5a && ptr_buf[9] == 0x5a);
        CHECK(out_buf[0] == 0x3c && out_buf[9] == 0x3c);

        // Negative: non-32-bit handle, NULL pointers, WDT_REMOTE_CALL, bogus context, bogus free_inst.
        HWND bad_h = (HWND)(ULONG_PTR)0x0000000123456789ULL;
        wire = (void *)(ULONG_PTR)0x1234;
        EXPECT_EXC(pHwndFrom, RPC_X_BAD_STUB_DATA, pHwndFrom(&bad_h, &wire));
        CHECK(wire == NULL);
        EXPECT_EXC(pHwndFrom, RPC_X_BAD_STUB_DATA, pHwndFrom(NULL, &wire));
        EXPECT_EXC(pHwndFrom, RPC_X_BAD_STUB_DATA, pHwndFrom(&h_in, NULL));

        RemotableHandle remote_rh = { WDT_REMOTE_CALL, { 0x1234 } };
        EXPECT_EXC(pHwndTo, RPC_S_CANNOT_SUPPORT, pHwndTo(&remote_rh, &h_out));
        remote_rh.fContext = 0x11223344UL;
        EXPECT_EXC(pHwndTo, RPC_X_BAD_STUB_DATA, pHwndTo(&remote_rh, &h_out));
        EXPECT_EXC(pHwndTo, RPC_X_BAD_STUB_DATA, pHwndTo(NULL, &h_out));
        EXPECT_EXC(pHwndFreeInst, RPC_X_BAD_STUB_DATA, pHwndFreeInst((void *)(ULONG_PTR)1));
    }

    // -----------------------------------------------------------------------
    // 2. UserBSTR_* (ordinals 384-387)
    // -----------------------------------------------------------------------
    {
        // 2a. NULL BSTR -> fFlags == 0xFFFFFFFF, clSize == 0 -> NULL BSTR
        BSTR b_null = NULL;
        void *wire = NULL;
        pBstrFrom(&b_null, &wire);
        CHECK(wire != NULL);
        DWORD hdr[2];
        memcpy(hdr, wire, sizeof(hdr));
        CHECK(hdr[0] == 0xffffffffUL && hdr[1] == 0);

        BSTR b_out = pSysAllocString(L"replace-me");
        CHECK(b_out != NULL);
        pBstrTo(wire, &b_out);
        CHECK(b_out == NULL);
        pBstrFreeInst(wire);

        // 2b. Empty non-null BSTR -> fFlags == 0, clSize == 0 -> non-null empty BSTR
        BSTR b_empty = pSysAllocString(L"");
        CHECK(b_empty != NULL);
        pBstrFrom(&b_empty, &wire);
        CHECK(wire != NULL);
        memcpy(hdr, wire, sizeof(hdr));
        CHECK(hdr[0] == 0 && hdr[1] == 0);
        pBstrTo(wire, &b_out);
        CHECK(b_out != NULL && pSysStringByteLen(b_out) == 0 && b_out[0] == 0);
        pBstrFreeLocal(&b_out);
        CHECK(b_out == NULL);
        pBstrFreeInst(wire);
        pSysFreeString(b_empty);

        // 2c. Embedded NUL UTF-16 BSTR via unaligned slots
        WCHAR embedded[3] = { L'A', 0, L'Z' };
        BSTR b_emb = pSysAllocStringLen(embedded, 3);
        CHECK(b_emb != NULL);
        BYTE b_in_buf[10], b_out_buf[10];
        memset(b_in_buf, 0x71, sizeof(b_in_buf));
        memset(b_out_buf, 0x72, sizeof(b_out_buf));
        memcpy(b_in_buf + 1, &b_emb, sizeof(BSTR));
        BSTR zero_b = NULL;
        memcpy(b_out_buf + 1, &zero_b, sizeof(BSTR));

        pBstrFrom(b_in_buf + 1, &wire);
        CHECK(wire != NULL);
        memcpy(hdr, wire, sizeof(hdr));
        CHECK(hdr[0] == 6 && hdr[1] == 3);
        pBstrTo(wire, b_out_buf + 1);
        memcpy(&b_out, b_out_buf + 1, sizeof(BSTR));
        CHECK(b_out != NULL && b_out != b_emb);
        CHECK(pSysStringLen(b_out) == 3 && pSysStringByteLen(b_out) == 6);
        CHECK(b_out[0] == L'A' && b_out[1] == 0 && b_out[2] == L'Z' && b_out[3] == 0);
        pBstrFreeLocal(b_out_buf + 1);
        memcpy(&b_out, b_out_buf + 1, sizeof(BSTR));
        CHECK(b_out == NULL);
        pBstrFreeInst(wire);
        pSysFreeString(b_emb);
        CHECK(b_in_buf[0] == 0x71 && b_in_buf[9] == 0x71);
        CHECK(b_out_buf[0] == 0x72 && b_out_buf[9] == 0x72);

        // 2d. Odd-byte binary BSTR (5 bytes)
        BYTE raw5[5] = { 0x11, 0x22, 0x33, 0x44, 0x55 };
        BSTR b_odd = pSysAllocStringByteLen((LPCSTR)raw5, 5);
        CHECK(b_odd != NULL);
        pBstrFrom(&b_odd, &wire);
        CHECK(wire != NULL);
        memcpy(hdr, wire, sizeof(hdr));
        CHECK(hdr[0] == 5 && hdr[1] == 3);
        pBstrTo(wire, &b_out);
        CHECK(b_out != NULL && pSysStringByteLen(b_out) == 5);
        CHECK(memcmp(b_out, raw5, 5) == 0);
        pBstrFreeLocal(&b_out);
        CHECK(b_out == NULL);
        pBstrFreeInst(wire);
        pSysFreeString(b_odd);

        // 2e. Negative BSTR cases
        pBstrFreeInst(NULL);
        pBstrFreeLocal(NULL);
        EXPECT_EXC(pBstrFrom, RPC_X_BAD_STUB_DATA, pBstrFrom(NULL, &wire));
        DWORD bad_null[2] = { 0xffffffffUL, 1 };
        EXPECT_EXC(pBstrTo, RPC_X_BAD_STUB_DATA, pBstrTo(bad_null, &b_out));
        DWORD bad_len[4] = { 6, 2, 0, 0 };
        EXPECT_EXC(pBstrTo, RPC_X_BAD_STUB_DATA, pBstrTo(bad_len, &b_out));
    }

    // -----------------------------------------------------------------------
    // 3. UserVARIANT_* (ordinals 388-391)
    // -----------------------------------------------------------------------
    {
        CHECK(SUCCEEDED(pCoInitializeEx(NULL, COINIT_APARTMENTTHREADED)));

        // 3a. VT_BSTR through unaligned VARIANT and unaligned wire blob
        BYTE v_in_buf[26], v_out_buf[26];
        memset(v_in_buf, 0xaa, sizeof(v_in_buf));
        memset(v_out_buf, 0xbb, sizeof(v_out_buf));
        VARIANT v_src;
        pVariantInit(&v_src);
        V_VT(&v_src) = VT_BSTR;
        V_BSTR(&v_src) = pSysAllocString(L"WireVar");
        CHECK(V_BSTR(&v_src) != NULL);
        memcpy(v_in_buf + 1, &v_src, sizeof(VARIANT));

        void *wire = NULL;
        pVarFrom(v_in_buf + 1, &wire);
        CHECK(wire != NULL);
        DWORD vhdr[2];
        memcpy(vhdr, wire, sizeof(vhdr));
        CHECK(vhdr[0] >= 3 && vhdr[1] == 0);

        size_t blob_bytes = (size_t)vhdr[0] * 8;
        BYTE unaligned_blob[128];
        CHECK(blob_bytes + 2 <= sizeof(unaligned_blob));
        memset(unaligned_blob, 0x77, sizeof(unaligned_blob));
        memcpy(unaligned_blob + 1, wire, blob_bytes);

        VARIANT v_empty;
        pVariantInit(&v_empty);
        memcpy(v_out_buf + 1, &v_empty, sizeof(VARIANT));
        pVarTo(unaligned_blob + 1, v_out_buf + 1);
        VARIANT v_dst;
        memcpy(&v_dst, v_out_buf + 1, sizeof(VARIANT));
        CHECK(V_VT(&v_dst) == VT_BSTR && V_BSTR(&v_dst) != NULL && V_BSTR(&v_dst) != V_BSTR(&v_src));
        CHECK(wcscmp(V_BSTR(&v_dst), L"WireVar") == 0);
        pVarFreeLocal(v_out_buf + 1);
        memcpy(&v_dst, v_out_buf + 1, sizeof(VARIANT));
        CHECK(V_VT(&v_dst) == VT_EMPTY);
        pVarFreeInst(wire);
        pVarFreeLocal(v_in_buf + 1);
        CHECK(v_in_buf[0] == 0xaa && v_in_buf[25] == 0xaa);
        CHECK(v_out_buf[0] == 0xbb && v_out_buf[25] == 0xbb);

        // 3b. VT_ARRAY | VT_I4 round-trip
        SAFEARRAY *sa = pSafeArrayCreateVector(VT_I4, 0, 3);
        CHECK(sa != NULL);
        LONG *elems = NULL;
        CHECK(SUCCEEDED(pSafeArrayAccessData(sa, (void **)&elems)));
        elems[0] = 10; elems[1] = -20; elems[2] = 30;
        CHECK(SUCCEEDED(pSafeArrayUnaccessData(sa)));
        pVariantInit(&v_src);
        V_VT(&v_src) = VT_ARRAY | VT_I4;
        V_ARRAY(&v_src) = sa;
        pVarFrom(&v_src, &wire);
        CHECK(wire != NULL);
        pVariantInit(&v_dst);
        pVarTo(wire, &v_dst);
        CHECK(V_VT(&v_dst) == (VT_ARRAY | VT_I4) && V_ARRAY(&v_dst) != NULL && V_ARRAY(&v_dst) != sa);
        LONG *got_elems = NULL;
        CHECK(SUCCEEDED(pSafeArrayAccessData(V_ARRAY(&v_dst), (void **)&got_elems)));
        CHECK(got_elems[0] == 10 && got_elems[1] == -20 && got_elems[2] == 30);
        CHECK(SUCCEEDED(pSafeArrayUnaccessData(V_ARRAY(&v_dst))));
        pVarFreeLocal(&v_dst);
        CHECK(V_VT(&v_dst) == VT_EMPTY);
        pVarFreeInst(wire);
        pVarFreeLocal(&v_src);

        // 3c. VT_BYREF | VT_I4 round-trip (owned task referent cleaned up by free_local)
        LONG ref_val = 777;
        pVariantInit(&v_src);
        V_VT(&v_src) = VT_BYREF | VT_I4;
        V_I4REF(&v_src) = &ref_val;
        pVarFrom(&v_src, &wire);
        CHECK(wire != NULL);
        pVariantInit(&v_dst);
        pVarTo(wire, &v_dst);
        CHECK(V_VT(&v_dst) == (VT_BYREF | VT_I4) && V_I4REF(&v_dst) != NULL && V_I4REF(&v_dst) != &ref_val);
        CHECK(*V_I4REF(&v_dst) == 777);
        pVarFreeLocal(&v_dst);
        CHECK(V_VT(&v_dst) == VT_EMPTY);
        pVarFreeInst(wire);

        // 3d. VT_UNKNOWN in-proc COM interface round-trip
        IStream *stm = NULL;
        CHECK(SUCCEEDED(pCreateStreamOnHGlobal(NULL, TRUE, &stm)) && stm != NULL);
        pVariantInit(&v_src);
        V_VT(&v_src) = VT_UNKNOWN;
        V_UNKNOWN(&v_src) = (IUnknown *)stm;
        pVarFrom(&v_src, &wire);
        CHECK(wire != NULL);
        pVariantInit(&v_dst);
        pVarTo(wire, &v_dst);
        CHECK(V_VT(&v_dst) == VT_UNKNOWN && V_UNKNOWN(&v_dst) != NULL);
        pVarFreeLocal(&v_dst);
        pVarFreeInst(wire);
        // Release original stream reference (now back to 1 -> 0).
        CHECK(stm->lpVtbl->Release(stm) == 0);

        // 3e. Negative VARIANT cases
        pVarFreeInst(NULL);
        pVarFreeLocal(NULL);
        VARIANT v_rec;
        pVariantInit(&v_rec);
        V_VT(&v_rec) = VT_RECORD;
        wire = (void *)(ULONG_PTR)0x99;
        EXPECT_EXC(pVarFrom, RPC_S_CANNOT_SUPPORT, pVarFrom(&v_rec, &wire));
        CHECK(wire == NULL);
        DWORD bad_res[6] = { 3, 1, VT_I4, 0, VT_I4, 0 };
        pVariantInit(&v_dst);
        EXPECT_EXC(pVarTo, RPC_X_BAD_STUB_DATA, pVarTo(bad_res, &v_dst));
        DWORD bad_cl[4] = { 2, 0, 0, 0 };
        EXPECT_EXC(pVarTo, RPC_S_INVALID_BOUND, pVarTo(bad_cl, &v_dst));

        pCoUninitialize();
    }

    // -----------------------------------------------------------------------
    // 4. UserEXCEPINFO_* (ordinals 392-395)
    // -----------------------------------------------------------------------
    {
        EXCEPINFO ei;
        memset(&ei, 0, sizeof(ei));
        ei.wCode = 0;
        ei.wReserved = 7;
        ei.bstrSource = pSysAllocString(L"TestSource");
        ei.bstrHelpFile = NULL;
        ei.pvReserved = (PVOID)(ULONG_PTR)0x1234;
        ei.pfnDeferredFillIn = deferred_fill_ok;
        CHECK(ei.bstrSource != NULL);

        deferred_calls = 0;
        void *wire = NULL;
        pExFrom(&ei, &wire);
        CHECK(wire != NULL && deferred_calls == 1);
        CHECK(ei.pfnDeferredFillIn == NULL);

        WireExcepInfo wex;
        memcpy(&wex, wire, sizeof(wex));
        CHECK(wex.wCode == 1042 && wex.wReserved == 7);
        CHECK(wex.bstrSource != NULL && wex.bstrDescription != NULL && wex.bstrHelpFile == NULL);
        CHECK(wex.dwHelpContext == 9001 && wex.pvReserved == 0 && wex.pfnDeferredFillIn == 0);
        CHECK(wex.scode == DISP_E_EXCEPTION);

        // Unmarshal into an unaligned EXCEPINFO buffer with canary bytes.
        BYTE ex_out_buf[sizeof(EXCEPINFO) + 2];
        memset(ex_out_buf, 0xcc, sizeof(ex_out_buf));
        memset(ex_out_buf + 1, 0, sizeof(EXCEPINFO));
        pExTo(wire, ex_out_buf + 1);
        EXCEPINFO out_ei;
        memcpy(&out_ei, ex_out_buf + 1, sizeof(out_ei));
        CHECK(out_ei.wCode == 1042 && out_ei.wReserved == 7);
        CHECK(out_ei.bstrSource && wcscmp(out_ei.bstrSource, L"TestSource") == 0);
        CHECK(out_ei.bstrDescription && wcscmp(out_ei.bstrDescription, L"Deferred description") == 0);
        CHECK(out_ei.bstrHelpFile == NULL);
        CHECK(out_ei.dwHelpContext == 9001 && out_ei.pvReserved == NULL && out_ei.pfnDeferredFillIn == NULL);
        CHECK(out_ei.scode == DISP_E_EXCEPTION);

        pExFreeLocal(ex_out_buf + 1);
        memcpy(&out_ei, ex_out_buf + 1, sizeof(out_ei));
        CHECK(out_ei.bstrSource == NULL && out_ei.bstrDescription == NULL && out_ei.bstrHelpFile == NULL);
        pExFreeInst(wire);
        pExFreeLocal(&ei);
        CHECK(ei.bstrSource == NULL && ei.bstrDescription == NULL);
        CHECK(ex_out_buf[0] == 0xcc && ex_out_buf[sizeof(EXCEPINFO) + 1] == 0xcc);

        // Negative EXCEPINFO cases: failing deferred callback, invalid callback, corrupt child blob.
        pExFreeInst(NULL);
        pExFreeLocal(NULL);
        EXCEPINFO fail_ei;
        memset(&fail_ei, 0, sizeof(fail_ei));
        fail_ei.pfnDeferredFillIn = deferred_fill_fail;
        wire = (void *)(ULONG_PTR)0x77;
        deferred_calls = 0;
        EXPECT_EXC(pExFrom, (DWORD)E_FAIL, pExFrom(&fail_ei, &wire));
        CHECK(deferred_calls == 1 && wire == NULL);

        memset(&fail_ei, 0, sizeof(fail_ei));
        fail_ei.pfnDeferredFillIn = (HRESULT (WINAPI *)(EXCEPINFO *))(ULONG_PTR)1;
        EXPECT_EXC(pExFrom, RPC_X_BAD_STUB_DATA, pExFrom(&fail_ei, &wire));
        CHECK(wire == NULL);

        // Corrupt wire child blob must fail atomically without clobbering destination.
        DWORD bad_blob[2] = { 0xffffffffUL, 2 };
        WireExcepInfo bad_wex;
        memset(&bad_wex, 0, sizeof(bad_wex));
        bad_wex.wCode = 55;
        bad_wex.bstrDescription = (FLAGGED_WORD_BLOB *)bad_blob;
        memset(&out_ei, 0, sizeof(out_ei));
        out_ei.wCode = 999;
        EXPECT_EXC(pExTo, RPC_X_BAD_STUB_DATA, pExTo(&bad_wex, &out_ei));
        CHECK(out_ei.wCode == 999 && out_ei.bstrSource == NULL);
    }

    // -----------------------------------------------------------------------
    // 5. UserMSG_* (ordinals 396-399)
    // -----------------------------------------------------------------------
    {
        BYTE m_in_buf[sizeof(MSG) + 2], m_out_buf[sizeof(MSG) + 2];
        memset(m_in_buf, 0x11, sizeof(m_in_buf));
        memset(m_out_buf, 0x22, sizeof(m_out_buf));

        MSG m_in;
        memset(&m_in, 0, sizeof(m_in));
        m_in.hwnd = (HWND)(INT_PTR)-2; // HWND_NOTOPMOST
        m_in.message = WM_KEYDOWN;
        m_in.wParam = (WPARAM)0x1122334455667788ULL;
        m_in.lParam = (LPARAM)-0x123456789LL;
        m_in.time = 123456789UL;
        m_in.pt.x = -320;
        m_in.pt.y = 640;
        memcpy(m_in_buf + 1, &m_in, sizeof(MSG));

        void *wire = NULL;
        pMsgFrom(m_in_buf + 1, &wire);
        CHECK(wire != NULL);
        WireMsg wm;
        memcpy(&wm, wire, sizeof(wm));
        CHECK(wm.hwnd.fContext == WDT_INPROC_CALL && wm.hwnd.u.hInproc == -2);
        CHECK(wm.message == WM_KEYDOWN && wm.wParam == m_in.wParam && wm.lParam == m_in.lParam);
        CHECK(wm.time == 123456789UL && wm.pt.x == -320 && wm.pt.y == 640);

        pMsgTo(wire, m_out_buf + 1);
        MSG m_out;
        memcpy(&m_out, m_out_buf + 1, sizeof(MSG));
        CHECK(m_out.hwnd == m_in.hwnd && m_out.message == m_in.message);
        CHECK(m_out.wParam == m_in.wParam && m_out.lParam == m_in.lParam);
        CHECK(m_out.time == m_in.time && m_out.pt.x == m_in.pt.x && m_out.pt.y == m_in.pt.y);

        pMsgFreeLocal(m_out_buf + 1);
        pMsgFreeInst(wire);
        pMsgFreeInst(NULL);
        pMsgFreeLocal(NULL);
        CHECK(m_in_buf[0] == 0x11 && m_in_buf[sizeof(MSG) + 1] == 0x11);
        CHECK(m_out_buf[0] == 0x22 && m_out_buf[sizeof(MSG) + 1] == 0x22);

        // Negative MSG cases
        m_in.hwnd = (HWND)(ULONG_PTR)0x0000000200000001ULL;
        wire = (void *)(ULONG_PTR)0x55;
        EXPECT_EXC(pMsgFrom, RPC_X_BAD_STUB_DATA, pMsgFrom(&m_in, &wire));
        CHECK(wire == NULL);
        EXPECT_EXC(pMsgFrom, RPC_X_BAD_STUB_DATA, pMsgFrom(NULL, &wire));

        wm.hwnd.fContext = WDT_REMOTE_CALL;
        EXPECT_EXC(pMsgTo, RPC_S_CANNOT_SUPPORT, pMsgTo(&wm, &m_out));
        wm.hwnd.fContext = 0xdeadbeefUL;
        EXPECT_EXC(pMsgTo, RPC_X_BAD_STUB_DATA, pMsgTo(&wm, &m_out));
    }

    CHECK(RemoveVectoredExceptionHandler(veh) != 0);
    puts("PASS zero_olewire");
    return 0;
}
