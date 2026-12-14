// Dynamic Win64 guest test for verified guest-local ole32.dll and combase.dll
// exports in crates/win32-rt/src/misc/ole32/ole98.rs:
//   ole32.dll!DllGetClassObjectWOW
//   ole32.dll!EnableHookObject / combase.dll!EnableHookObject
//   ole32.dll!GetHookInterface / combase.dll!GetHookInterface
//   combase.dll!HkOleRegisterObject
//   combase.dll!InternalServerExceptionFilter
//   combase.dll!InternalCallAsProxyExceptionFilter
//   combase.dll!InternalAppInvokeExceptionFilter
//   combase.dll!InternalCallFrameExceptionFilter
//   combase.dll!InternalCanMakeOutCall
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <wchar.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#ifndef E_UNEXPECTED
#define E_UNEXPECTED ((HRESULT)0x8000FFFFL)
#endif
#ifndef CLASS_E_NOAGGREGATION
#define CLASS_E_NOAGGREGATION ((HRESULT)0x80040110L)
#endif
#ifndef MK_E_SYNTAX
#define MK_E_SYNTAX ((HRESULT)0x800401E4L)
#endif
#ifndef RPC_E_CANTCALLOUT_ININPUTSYNCCALL
#define RPC_E_CANTCALLOUT_ININPUTSYNCCALL ((HRESULT)0x8001010DL)
#endif
#ifndef WM_APP
#define WM_APP 0x8000u
#endif
#ifndef ISMEX_SEND
#define ISMEX_SEND 1u
#endif
#ifndef ISMEX_REPLIED
#define ISMEX_REPLIED 8u
#endif

typedef struct {
    uint32_t Data1;
    uint16_t Data2;
    uint16_t Data3;
    uint8_t Data4[8];
} GUID_LOCAL;
_Static_assert(sizeof(GUID_LOCAL) == 16, "GUID size");

static const GUID_LOCAL IID_IUNKNOWN =
    {0x00000000u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL IID_ICLASSFACTORY =
    {0x00000001u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL IID_IMONIKER =
    {0x0000000fu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL IID_IPERSIST =
    {0x0000010cu, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL IID_IOLEOBJECT =
    {0x00000112u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL IID_IPARSEDISPLAYNAME =
    {0x0000011au, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL IID_IGIT =
    {0x00000146u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL IID_ICATINFO =
    {0x0002e013u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL IID_BOGUS =
    {0x11223344u, 0x5566u, 0x7788u, {0x99, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF, 0x00}};

static const GUID_LOCAL CLSID_STDOLELINK =
    {0x00000300u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL CLSID_FILEMONIKER =
    {0x00000303u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL CLSID_ITEMMONIKER =
    {0x00000304u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL CLSID_ANTIMONIKER =
    {0x00000305u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL CLSID_POINTERMONIKER =
    {0x00000306u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL CLSID_COMPOSITEMONIKER =
    {0x00000309u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL CLSID_CLASSMONIKER =
    {0x0000031au, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL CLSID_STDGLOBALTABLE =
    {0x00000323u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL CLSID_OBJREFMONIKER =
    {0x00000327u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL CLSID_STDCATMANAGER =
    {0x0002e005u, 0x0000u, 0x0000u, {0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46}};
static const GUID_LOCAL CLSID_CUSTOM_EMBED =
    {0x41107a3eu, 0x6648u, 0x4c4au, {0xB1, 0x06, 0x1F, 0x78, 0xEB, 0xC2, 0x4B, 0x73}};

// Minimal COM vtable helpers.
typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *this_, const GUID_LOCAL *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *this_);
    ULONG   (WINAPI *Release)(void *this_);
} IUnknownVtblLocal;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *this_, const GUID_LOCAL *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *this_);
    ULONG   (WINAPI *Release)(void *this_);
    HRESULT (WINAPI *CreateInstance)(void *this_, void *outer, const GUID_LOCAL *riid, void **ppv);
    HRESULT (WINAPI *LockServer)(void *this_, BOOL fLock);
} IClassFactoryVtblLocal;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *this_, const GUID_LOCAL *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *this_);
    ULONG   (WINAPI *Release)(void *this_);
    HRESULT (WINAPI *GetClassID)(void *this_, GUID_LOCAL *pClassID);
} IPersistVtblLocal;

typedef struct {
    HRESULT (WINAPI *QueryInterface)(void *this_, const GUID_LOCAL *riid, void **ppv);
    ULONG   (WINAPI *AddRef)(void *this_);
    ULONG   (WINAPI *Release)(void *this_);
    HRESULT (WINAPI *ParseDisplayName)(void *this_, void *pbc, const wchar_t *name, ULONG *eaten, void **ppmk);
} IParseDisplayNameVtblLocal;

typedef struct { const IUnknownVtblLocal *lpVtbl; } IUnknownLocal;
typedef struct { const IClassFactoryVtblLocal *lpVtbl; } IClassFactoryLocal;
typedef struct { const IPersistVtblLocal *lpVtbl; } IPersistLocal;
typedef struct { const IParseDisplayNameVtblLocal *lpVtbl; } IParseDisplayNameLocal;

// Guest hook object & exported hook DLL entry points hosted inside this exe.
typedef struct {
    const IUnknownVtblLocal *lpVtbl;
    LONG refs;
} GuestHookObj;

static HRESULT WINAPI guest_hook_qi(void *this_, const GUID_LOCAL *riid, void **ppv) {
    if (!ppv) return E_POINTER;
    *ppv = NULL;
    if (!riid) return E_INVALIDARG;
    if (memcmp(riid, &IID_IUNKNOWN, sizeof(GUID_LOCAL)) == 0) {
        GuestHookObj *o = (GuestHookObj *)this_;
        InterlockedIncrement(&o->refs);
        *ppv = o;
        return S_OK;
    }
    return E_NOINTERFACE;
}

static ULONG WINAPI guest_hook_addref(void *this_) {
    GuestHookObj *o = (GuestHookObj *)this_;
    return (ULONG)InterlockedIncrement(&o->refs);
}

static ULONG WINAPI guest_hook_release(void *this_) {
    GuestHookObj *o = (GuestHookObj *)this_;
    return (ULONG)InterlockedDecrement(&o->refs);
}

static const IUnknownVtblLocal g_guest_hook_vtbl = {
    guest_hook_qi,
    guest_hook_addref,
    guest_hook_release,
};

static GuestHookObj g_guest_hook_obj = { &g_guest_hook_vtbl, 1 };
static BOOL g_hook_enabled = FALSE;
static int g_hook_enable_calls = 0;
static int g_hook_init_calls = 0;
static int g_hook_uninit_calls = 0;
static int g_hook_get_calls = 0;
static int g_hook_register_calls = 0;
static GUID_LOCAL g_hook_last_clsid;
static GUID_LOCAL g_hook_last_iid;
static void *g_hook_last_obj = NULL;
static BOOL g_hook_last_new = FALSE;

__declspec(dllexport) HRESULT WINAPI InitHookOle(void) {
    ++g_hook_init_calls;
    return S_OK;
}

__declspec(dllexport) HRESULT WINAPI UninitHookOle(void) {
    ++g_hook_uninit_calls;
    return S_OK;
}

__declspec(dllexport) HRESULT WINAPI EnableHookObject(BOOL bEnable, BOOL *pbPrevious) {
    BOOL prev = g_hook_enabled;
    g_hook_enabled = bEnable ? TRUE : FALSE;
    g_hook_enable_calls++;
    if (pbPrevious) {
        memcpy(pbPrevious, &prev, sizeof(prev));
    }
    return S_OK;
}

__declspec(dllexport) HRESULT WINAPI GetHookInterface(void **ppHook) {
    if (!ppHook) return E_POINTER;
    g_hook_get_calls++;
    InterlockedIncrement(&g_guest_hook_obj.refs);
    void *p = &g_guest_hook_obj;
    memcpy(ppHook, &p, sizeof(p));
    return S_OK;
}

__declspec(dllexport) HRESULT WINAPI HkOleRegisterObject(
    const GUID_LOCAL *rclsid,
    const GUID_LOCAL *riid,
    void *pvObject,
    BOOL fNewObject
) {
    if (!rclsid || !riid) return E_INVALIDARG;
    memcpy(&g_hook_last_clsid, rclsid, sizeof(GUID_LOCAL));
    memcpy(&g_hook_last_iid, riid, sizeof(GUID_LOCAL));
    g_hook_last_obj = pvObject;
    g_hook_last_new = fNewObject;
    g_hook_register_calls++;
    return S_OK;
}

// API typedefs.
typedef HRESULT (WINAPI *fn_DllGetClassObjectWOW)(const GUID_LOCAL *, const GUID_LOCAL *, void **);
typedef HRESULT (WINAPI *fn_EnableHookObject)(BOOL, BOOL *);
typedef HRESULT (WINAPI *fn_GetHookInterface)(void **);
typedef HRESULT (WINAPI *fn_HkOleRegisterObject)(const GUID_LOCAL *, const GUID_LOCAL *, void *, BOOL);
typedef LONG    (WINAPI *fn_ServerExceptionFilter)(const EXCEPTION_POINTERS *);
typedef LONG    (WINAPI *fn_AppInvokeExceptionFilter)(const EXCEPTION_POINTERS *, void *, const GUID_LOCAL *, ULONG);
typedef LONG    (WINAPI *fn_CallFrameExceptionFilter)(const EXCEPTION_POINTERS *, HRESULT *);
typedef HRESULT (WINAPI *fn_InternalCanMakeOutCall)(DWORD);
typedef HRESULT (WINAPI *fn_CreateBindCtx)(DWORD, void **);
typedef HRESULT (WINAPI *fn_CoInitializeEx)(void *, DWORD);
typedef void    (WINAPI *fn_CoUninitialize)(void);

typedef LONG (WINAPI *fn_RegCreateKeyExA)(HKEY, LPCSTR, DWORD, LPSTR, DWORD, DWORD, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *fn_RegSetValueExA)(HKEY, LPCSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);
typedef LONG (WINAPI *fn_RegDeleteKeyA)(HKEY, LPCSTR);

typedef ATOM    (WINAPI *fn_RegisterClassExW)(const WNDCLASSEXW *);
typedef HWND    (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *fn_GetMessageW)(LPMSG, HWND, UINT, UINT);
typedef LRESULT (WINAPI *fn_DispatchMessageW)(const MSG *);
typedef LRESULT (WINAPI *fn_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);
typedef LRESULT (WINAPI *fn_SendMessageW)(HWND, UINT, WPARAM, LPARAM);
typedef BOOL    (WINAPI *fn_ReplyMessage)(LRESULT);
typedef DWORD   (WINAPI *fn_InSendMessageEx)(LPVOID);
typedef void    (WINAPI *fn_PostQuitMessage)(int);

// Cross-thread SendMessage state for InternalCanMakeOutCall test.
static fn_InternalCanMakeOutCall g_can_make_out_call = NULL;
static fn_DefWindowProcW g_def_wnd_proc = NULL;
static fn_ReplyMessage g_reply_message = NULL;
static fn_InSendMessageEx g_in_send_msg_ex = NULL;
static fn_PostQuitMessage g_post_quit = NULL;
static fn_SendMessageW g_send_message = NULL;

static volatile int g_wndproc_ran = 0;
static volatile DWORD g_ismex_before = 0;
static volatile DWORD g_ismex_after = 0;
static volatile HRESULT g_hr_before_sync = E_FAIL;
static volatile HRESULT g_hr_before_input = E_FAIL;
static volatile HRESULT g_hr_after_sync = E_FAIL;
static volatile LRESULT g_send_result = 0;

static LRESULT CALLBACK outcall_wnd_proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_APP + 7u) {
        g_ismex_before = g_in_send_msg_ex(NULL);
        g_hr_before_sync = g_can_make_out_call(1u);
        g_hr_before_input = g_can_make_out_call(3u);
        g_reply_message(77);
        g_ismex_after = g_in_send_msg_ex(NULL);
        g_hr_after_sync = g_can_make_out_call(1u);
        g_wndproc_ran = 1;
        g_post_quit(0);
        return 77;
    }
    return g_def_wnd_proc(hwnd, msg, wp, lp);
}

static DWORD WINAPI sender_thread(LPVOID param) {
    HWND hwnd = (HWND)param;
    g_send_result = g_send_message(hwnd, WM_APP + 7u, 0, 0);
    return 0;
}

static int guid_eq(const GUID_LOCAL *a, const GUID_LOCAL *b) {
    return memcmp(a, b, sizeof(GUID_LOCAL)) == 0;
}

int main(void) {
    HMODULE ole32 = LoadLibraryA("ole32.dll");
    CHECK(ole32 != NULL);
    HMODULE combase = LoadLibraryA("combase.dll");
    CHECK(combase != NULL);
    HMODULE advapi32 = LoadLibraryA("advapi32.dll");
    CHECK(advapi32 != NULL);
    HMODULE user32 = LoadLibraryA("user32.dll");
    CHECK(user32 != NULL);

    GET(ole32, fn_DllGetClassObjectWOW, DllGetClassObjectWOW);
    GET(ole32, fn_CreateBindCtx, CreateBindCtx);
    GET(ole32, fn_CoInitializeEx, CoInitializeEx);
    GET(ole32, fn_CoUninitialize, CoUninitialize);
    fn_EnableHookObject pOleEnableHook =
        (fn_EnableHookObject)(void *)GetProcAddress(ole32, "EnableHookObject");
    CHECK(pOleEnableHook != NULL);
    fn_GetHookInterface pOleGetHook =
        (fn_GetHookInterface)(void *)GetProcAddress(ole32, "GetHookInterface");
    CHECK(pOleGetHook != NULL);

    fn_EnableHookObject pCbEnableHook =
        (fn_EnableHookObject)(void *)GetProcAddress(combase, "EnableHookObject");
    CHECK(pCbEnableHook != NULL);
    fn_GetHookInterface pCbGetHook =
        (fn_GetHookInterface)(void *)GetProcAddress(combase, "GetHookInterface");
    CHECK(pCbGetHook != NULL);
    GET(combase, fn_HkOleRegisterObject, HkOleRegisterObject);
    GET(combase, fn_ServerExceptionFilter, InternalServerExceptionFilter);
    GET(combase, fn_ServerExceptionFilter, InternalCallAsProxyExceptionFilter);
    GET(combase, fn_AppInvokeExceptionFilter, InternalAppInvokeExceptionFilter);
    GET(combase, fn_CallFrameExceptionFilter, InternalCallFrameExceptionFilter);
    GET(combase, fn_InternalCanMakeOutCall, InternalCanMakeOutCall);

    GET(advapi32, fn_RegCreateKeyExA, RegCreateKeyExA);
    GET(advapi32, fn_RegSetValueExA, RegSetValueExA);
    GET(advapi32, fn_RegCloseKey, RegCloseKey);
    GET(advapi32, fn_RegDeleteKeyA, RegDeleteKeyA);

    GET(user32, fn_RegisterClassExW, RegisterClassExW);
    GET(user32, fn_CreateWindowExW, CreateWindowExW);
    GET(user32, fn_DestroyWindow, DestroyWindow);
    GET(user32, fn_GetMessageW, GetMessageW);
    GET(user32, fn_DispatchMessageW, DispatchMessageW);
    GET(user32, fn_DefWindowProcW, DefWindowProcW);
    GET(user32, fn_SendMessageW, SendMessageW);
    GET(user32, fn_ReplyMessage, ReplyMessage);
    GET(user32, fn_InSendMessageEx, InSendMessageEx);
    GET(user32, fn_PostQuitMessage, PostQuitMessage);

    CHECK(pCoInitializeEx(NULL, 2u /* COINIT_APARTMENTTHREADED */) == S_OK);

    // -----------------------------------------------------------------------
    // 1. ole32.dll!DllGetClassObjectWOW
    // -----------------------------------------------------------------------
    {
        void *out = (void *)(uintptr_t)0xdead;
        CHECK(pDllGetClassObjectWOW(&CLSID_FILEMONIKER, &IID_ICLASSFACTORY, NULL) == E_INVALIDARG);
        CHECK(pDllGetClassObjectWOW(NULL, &IID_ICLASSFACTORY, &out) == E_INVALIDARG);
        CHECK(out == NULL);
        out = (void *)(uintptr_t)0xdead;
        CHECK(pDllGetClassObjectWOW(&CLSID_FILEMONIKER, NULL, &out) == E_INVALIDARG);
        CHECK(out == NULL);

        // Unaligned GUIDs and output pointer for CLSID_ClassMoniker.
        uint8_t raw_clsid[18];
        uint8_t raw_iid[18];
        uint8_t raw_out[10];
        memset(raw_clsid, 0, sizeof(raw_clsid));
        memset(raw_iid, 0, sizeof(raw_iid));
        memset(raw_out, 0xAA, sizeof(raw_out));
        memcpy(raw_clsid + 1, &CLSID_CLASSMONIKER, 16);
        memcpy(raw_iid + 1, &IID_ICLASSFACTORY, 16);
        CHECK(pDllGetClassObjectWOW(
            (const GUID_LOCAL *)(raw_clsid + 1),
            (const GUID_LOCAL *)(raw_iid + 1),
            (void **)(raw_out + 1)
        ) == S_OK);
        CHECK(raw_out[0] == 0xAA && raw_out[9] == 0xAA);
        IClassFactoryLocal *cf = NULL;
        memcpy(&cf, raw_out + 1, sizeof(cf));
        CHECK(cf != NULL);

        // Aggregation rejected on moniker factory; CreateInstance returns real IMoniker.
        void *mk_ptr = (void *)(uintptr_t)0x1234;
        CHECK(cf->lpVtbl->CreateInstance(cf, cf, &IID_IMONIKER, &mk_ptr) == CLASS_E_NOAGGREGATION);
        CHECK(mk_ptr == NULL);
        CHECK(cf->lpVtbl->CreateInstance(cf, NULL, &IID_IMONIKER, &mk_ptr) == S_OK);
        CHECK(mk_ptr != NULL);
        GUID_LOCAL got = {0};
        CHECK(((IPersistLocal *)mk_ptr)->lpVtbl->GetClassID(mk_ptr, &got) == S_OK);
        CHECK(guid_eq(&got, &CLSID_CLASSMONIKER));
        ((IUnknownLocal *)mk_ptr)->lpVtbl->Release(mk_ptr);

        // Dual-vtable IParseDisplayName on CLSID_ClassMoniker.
        IParseDisplayNameLocal *pdn = NULL;
        CHECK(cf->lpVtbl->QueryInterface(cf, &IID_IPARSEDISPLAYNAME, (void **)&pdn) == S_OK);
        CHECK(pdn != NULL && (void *)pdn != (void *)cf);
        void *cf2 = NULL;
        CHECK(pdn->lpVtbl->QueryInterface(pdn, &IID_ICLASSFACTORY, &cf2) == S_OK);
        CHECK(cf2 == (void *)cf);
        ((IUnknownLocal *)cf2)->lpVtbl->Release(cf2);

        void *pbc = NULL;
        CHECK(pCreateBindCtx(0, &pbc) == S_OK);
        const wchar_t *clsid_name = L"clsid:00000303-0000-0000-C000-000000000046:";
        ULONG eaten = 0;
        void *parsed_mk = NULL;
        CHECK(pdn->lpVtbl->ParseDisplayName(pdn, pbc, clsid_name, &eaten, &parsed_mk) == S_OK);
        CHECK(eaten == (ULONG)wcslen(clsid_name));
        CHECK(parsed_mk != NULL);
        memset(&got, 0, sizeof(got));
        CHECK(((IPersistLocal *)parsed_mk)->lpVtbl->GetClassID(parsed_mk, &got) == S_OK);
        CHECK(guid_eq(&got, &CLSID_CLASSMONIKER));
        ((IUnknownLocal *)parsed_mk)->lpVtbl->Release(parsed_mk);
        CHECK(pdn->lpVtbl->ParseDisplayName(pdn, pbc, L"invalid:foo", &eaten, &parsed_mk) == MK_E_SYNTAX);
        CHECK(parsed_mk == NULL);
        pdn->lpVtbl->Release(pdn);
        cf->lpVtbl->Release(cf);

        // IParseDisplayName on CLSID_FileMoniker with a real temp file in the guest drive.
        wchar_t tmp_dir[MAX_PATH];
        DWORD tlen = GetTempPathW(MAX_PATH, tmp_dir);
        CHECK(tlen > 0 && tlen < MAX_PATH - 32);
        wchar_t file_path[MAX_PATH];
        wcscpy(file_path, tmp_dir);
        wcscat(file_path, L"zero_ole98_mk.txt");
        HANDLE hf = CreateFileW(file_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
        CHECK(hf != INVALID_HANDLE_VALUE);
        CloseHandle(hf);

        IParseDisplayNameLocal *fpdn = NULL;
        CHECK(pDllGetClassObjectWOW(&CLSID_FILEMONIKER, &IID_IPARSEDISPLAYNAME, (void **)&fpdn) == S_OK);
        CHECK(fpdn != NULL);
        wchar_t disp[MAX_PATH + 16];
        wcscpy(disp, L"file:");
        wcscat(disp, file_path);
        eaten = 0;
        parsed_mk = NULL;
        CHECK(fpdn->lpVtbl->ParseDisplayName(fpdn, pbc, disp, &eaten, &parsed_mk) == S_OK);
        CHECK(eaten == (ULONG)wcslen(disp));
        CHECK(parsed_mk != NULL);
        memset(&got, 0, sizeof(got));
        CHECK(((IPersistLocal *)parsed_mk)->lpVtbl->GetClassID(parsed_mk, &got) == S_OK);
        CHECK(guid_eq(&got, &CLSID_FILEMONIKER));
        ((IUnknownLocal *)parsed_mk)->lpVtbl->Release(parsed_mk);
        CHECK(fpdn->lpVtbl->ParseDisplayName(fpdn, pbc, L"no_colon_here", &eaten, &parsed_mk) == MK_E_SYNTAX);
        fpdn->lpVtbl->Release(fpdn);
        DeleteFileW(file_path);
        ((IUnknownLocal *)pbc)->lpVtbl->Release(pbc);

        // All remaining moniker CLSIDs.
        const GUID_LOCAL monikers[] = {
            CLSID_FILEMONIKER,
            CLSID_ITEMMONIKER,
            CLSID_ANTIMONIKER,
            CLSID_POINTERMONIKER,
            CLSID_COMPOSITEMONIKER,
            CLSID_OBJREFMONIKER,
        };
        for (size_t i = 0; i < sizeof(monikers) / sizeof(monikers[0]); i++) {
            IClassFactoryLocal *mf = NULL;
            CHECK(pDllGetClassObjectWOW(&monikers[i], &IID_ICLASSFACTORY, (void **)&mf) == S_OK);
            void *m = NULL;
            CHECK(mf->lpVtbl->CreateInstance(mf, NULL, &IID_IMONIKER, &m) == S_OK);
            memset(&got, 0, sizeof(got));
            CHECK(((IPersistLocal *)m)->lpVtbl->GetClassID(m, &got) == S_OK);
            CHECK(guid_eq(&got, &monikers[i]));
            ((IUnknownLocal *)m)->lpVtbl->Release(m);
            mf->lpVtbl->Release(mf);
        }

        // Builtin GIT, Component Categories Manager, StdOleLink, and CDefClassFactory fallback.
        IClassFactoryLocal *git_cf = NULL;
        CHECK(pDllGetClassObjectWOW(&CLSID_STDGLOBALTABLE, &IID_ICLASSFACTORY, (void **)&git_cf) == S_OK);
        void *git = NULL;
        CHECK(git_cf->lpVtbl->CreateInstance(git_cf, NULL, &IID_IGIT, &git) == S_OK);
        ((IUnknownLocal *)git)->lpVtbl->Release(git);
        git_cf->lpVtbl->Release(git_cf);

        IClassFactoryLocal *cat_cf = NULL;
        CHECK(pDllGetClassObjectWOW(&CLSID_STDCATMANAGER, &IID_ICLASSFACTORY, (void **)&cat_cf) == S_OK);
        void *cat = NULL;
        CHECK(cat_cf->lpVtbl->CreateInstance(cat_cf, NULL, &IID_ICATINFO, &cat) == S_OK);
        ((IUnknownLocal *)cat)->lpVtbl->Release(cat);
        cat_cf->lpVtbl->Release(cat_cf);

        IClassFactoryLocal *link_cf = NULL;
        CHECK(pDllGetClassObjectWOW(&CLSID_STDOLELINK, &IID_ICLASSFACTORY, (void **)&link_cf) == S_OK);
        void *link = NULL;
        CHECK(link_cf->lpVtbl->CreateInstance(link_cf, NULL, &IID_IOLEOBJECT, &link) == S_OK);
        ((IUnknownLocal *)link)->lpVtbl->Release(link);
        link_cf->lpVtbl->Release(link_cf);

        void *bad_cf = (void *)(uintptr_t)0xdead;
        CHECK(pDllGetClassObjectWOW(&CLSID_CUSTOM_EMBED, &IID_BOGUS, &bad_cf) == E_NOINTERFACE);
        CHECK(bad_cf == NULL);

        IClassFactoryLocal *def_cf = NULL;
        CHECK(pDllGetClassObjectWOW(&CLSID_CUSTOM_EMBED, &IID_ICLASSFACTORY, (void **)&def_cf) == S_OK);
        void *def_obj = NULL;
        CHECK(def_cf->lpVtbl->CreateInstance(def_cf, NULL, &IID_IPERSIST, &def_obj) == S_OK);
        memset(&got, 0, sizeof(got));
        CHECK(((IPersistLocal *)def_obj)->lpVtbl->GetClassID(def_obj, &got) == S_OK);
        CHECK(guid_eq(&got, &CLSID_CUSTOM_EMBED));
        ((IUnknownLocal *)def_obj)->lpVtbl->Release(def_obj);
        def_cf->lpVtbl->Release(def_cf);
    }

    // -----------------------------------------------------------------------
    // 2. EnableHookObject / GetHookInterface / HkOleRegisterObject
    //    (both ole32.dll and combase.dll entry points)
    // -----------------------------------------------------------------------
    {
        BOOL prev = -1;
        void *hook = (void *)(uintptr_t)0xdead;
        CHECK(pOleEnableHook(FALSE, &prev) == E_UNEXPECTED);
        CHECK(pOleEnableHook(TRUE, &prev) == E_UNEXPECTED);
        CHECK(pOleGetHook(&hook) == E_NOINTERFACE);
        CHECK(pCbGetHook(&hook) == E_NOINTERFACE);
        CHECK(pHkOleRegisterObject(&CLSID_CUSTOM_EMBED, &IID_IUNKNOWN, NULL, TRUE) == E_NOINTERFACE);

        char exe_path[MAX_PATH];
        DWORD elen = GetModuleFileNameA(NULL, exe_path, MAX_PATH);
        CHECK(elen > 0 && elen < MAX_PATH);

        const char *hook_clsid = "{98989898-1234-5678-9ABC-DEF012345678}";
        HKEY hk_hook = NULL;
        CHECK(pRegCreateKeyExA(
            HKEY_LOCAL_MACHINE,
            "Software\\Microsoft\\HookOleObject",
            0, NULL, 0, KEY_WRITE, NULL, &hk_hook, NULL
        ) == ERROR_SUCCESS);
        CHECK(pRegSetValueExA(
            hk_hook, "CLSID", 0, REG_SZ,
            (const BYTE *)hook_clsid, (DWORD)strlen(hook_clsid) + 1u
        ) == ERROR_SUCCESS);
        pRegCloseKey(hk_hook);

        HKEY hk_inproc = NULL;
        CHECK(pRegCreateKeyExA(
            HKEY_CLASSES_ROOT,
            "CLSID\\{98989898-1234-5678-9ABC-DEF012345678}\\InprocServer32",
            0, NULL, 0, KEY_WRITE, NULL, &hk_inproc, NULL
        ) == ERROR_SUCCESS);
        CHECK(pRegSetValueExA(
            hk_inproc, NULL, 0, REG_SZ,
            (const BYTE *)exe_path, elen + 1u
        ) == ERROR_SUCCESS);
        pRegCloseKey(hk_inproc);

        // Positive path through ole32.dll and combase.dll sharing loaded hook state.
        uint8_t prev_buf[6];
        memset(prev_buf, 0xEE, sizeof(prev_buf));
        CHECK(pOleEnableHook(TRUE, (BOOL *)(prev_buf + 1)) == S_OK);
        CHECK(prev_buf[0] == 0xEE && prev_buf[5] == 0xEE);
        memcpy(&prev, prev_buf + 1, sizeof(prev));
        CHECK(prev == FALSE);
        CHECK(g_hook_enable_calls == 1 && g_hook_enabled == TRUE);

        CHECK(pCbEnableHook(TRUE, &prev) == S_OK);
        CHECK(prev == TRUE && g_hook_enable_calls == 2);

        void *h1 = NULL;
        CHECK(pOleGetHook(&h1) == S_OK);
        CHECK(h1 == (void *)&g_guest_hook_obj && g_hook_get_calls == 1);
        void *h_qi = NULL;
        CHECK(((IUnknownLocal *)h1)->lpVtbl->QueryInterface(h1, &IID_IUNKNOWN, &h_qi) == S_OK);
        CHECK(h_qi == h1);
        ((IUnknownLocal *)h_qi)->lpVtbl->Release(h_qi);

        void *h2 = NULL;
        CHECK(pCbGetHook(&h2) == S_OK);
        CHECK(h2 == h1 && g_hook_get_calls == 2);

        CHECK(pHkOleRegisterObject(&CLSID_CUSTOM_EMBED, &IID_IPERSIST, h1, TRUE) == S_OK);
        CHECK(g_hook_register_calls == 1);
        CHECK(guid_eq(&g_hook_last_clsid, &CLSID_CUSTOM_EMBED));
        CHECK(guid_eq(&g_hook_last_iid, &IID_IPERSIST));
        CHECK(g_hook_last_obj == h1 && g_hook_last_new == TRUE);

        ((IUnknownLocal *)h2)->lpVtbl->Release(h2);
        ((IUnknownLocal *)h1)->lpVtbl->Release(h1);

        CHECK(pCbEnableHook(FALSE, &prev) == S_OK);
        CHECK(prev == TRUE && g_hook_enabled == FALSE);
        CHECK(g_hook_init_calls == 0 && g_hook_uninit_calls == 0);
        pCoUninitialize();
        CHECK(g_hook_uninit_calls == 1);
        CHECK(pOleGetHook(&hook) == E_NOINTERFACE);
        CHECK(pCoInitializeEx(NULL, 2u) == S_OK);
        CHECK(pCoInitializeEx(NULL, 2u) == 1);
        CHECK(g_hook_init_calls == 1);
        pCoUninitialize();
        CHECK(g_hook_uninit_calls == 1);

        pRegDeleteKeyA(HKEY_CLASSES_ROOT, "CLSID\\{98989898-1234-5678-9ABC-DEF012345678}\\InprocServer32");
        pRegDeleteKeyA(HKEY_CLASSES_ROOT, "CLSID\\{98989898-1234-5678-9ABC-DEF012345678}");
        pRegDeleteKeyA(HKEY_LOCAL_MACHINE, "Software\\Microsoft\\HookOleObject");
    }

    // -----------------------------------------------------------------------
    // 3. combase.dll Exception Filters
    // -----------------------------------------------------------------------
    {
        _Static_assert(offsetof(EXCEPTION_RECORD, NumberParameters) == 0x18, "NumberParameters offset");
        _Static_assert(offsetof(EXCEPTION_RECORD, ExceptionInformation) == 0x20, "ExceptionInformation offset");

        CHECK(pInternalServerExceptionFilter(NULL) == 0);
        CHECK(pInternalCallAsProxyExceptionFilter(NULL) == 0);
        CHECK(pInternalAppInvokeExceptionFilter(NULL, NULL, NULL, 0) == 0);
        HRESULT hr = (HRESULT)0x11223344L;
        CHECK(pInternalCallFrameExceptionFilter(NULL, &hr) == 0);
        CHECK(hr == (HRESULT)0x11223344L);

        // Fatal exception -> EXCEPTION_CONTINUE_SEARCH (0), *phr untouched.
        EXCEPTION_RECORD rec;
        memset(&rec, 0, sizeof(rec));
        rec.ExceptionCode = STATUS_ACCESS_VIOLATION;
        EXCEPTION_POINTERS ep;
        ep.ExceptionRecord = &rec;
        ep.ContextRecord = NULL;
        CHECK(pInternalServerExceptionFilter(&ep) == 0);
        CHECK(pInternalCallAsProxyExceptionFilter(&ep) == 0);
        CHECK(pInternalAppInvokeExceptionFilter(&ep, NULL, &IID_IUNKNOWN, 3u) == 0);
        hr = (HRESULT)0x22334455L;
        CHECK(pInternalCallFrameExceptionFilter(&ep, &hr) == 0);
        CHECK(hr == (HRESULT)0x22334455L);

        // Non-fatal exception -> EXCEPTION_EXECUTE_HANDLER (1), unaligned *phr updated.
        rec.ExceptionCode = 0xE06D7363u;
        CHECK(pInternalServerExceptionFilter(&ep) == 1);
        CHECK(pInternalCallAsProxyExceptionFilter(&ep) == 1);
        CHECK(pInternalAppInvokeExceptionFilter(&ep, NULL, &IID_IUNKNOWN, 4u) == 1);
        uint8_t hr_buf[6];
        memset(hr_buf, 0xCC, sizeof(hr_buf));
        CHECK(pInternalCallFrameExceptionFilter(&ep, (HRESULT *)(hr_buf + 1)) == 1);
        CHECK(hr_buf[0] == 0xCC && hr_buf[5] == 0xCC);
        memcpy(&hr, hr_buf + 1, sizeof(hr));
        CHECK(hr == (HRESULT)0xE06D7363L);

        // E_FAIL + NumberParameters == 1 extracts ExceptionInformation[0].
        rec.ExceptionCode = (DWORD)E_FAIL;
        rec.NumberParameters = 1u;
        rec.ExceptionInformation[0] = (ULONG_PTR)(DWORD)E_INVALIDARG;
        hr = S_OK;
        CHECK(pInternalCallFrameExceptionFilter(&ep, &hr) == 1);
        CHECK(hr == E_INVALIDARG);

        // 0xCBADF00D returns EXCEPTION_CONTINUE_SEARCH without overwriting *phr.
        rec.ExceptionCode = 0xCBADF00Du;
        rec.NumberParameters = 0u;
        hr = (HRESULT)0x33445566L;
        CHECK(pInternalCallFrameExceptionFilter(&ep, &hr) == 0);
        CHECK(hr == (HRESULT)0x33445566L);
    }

    // -----------------------------------------------------------------------
    // 4. combase.dll!InternalCanMakeOutCall with live cross-thread SendMessage
    // -----------------------------------------------------------------------
    {
        CHECK(pInternalCanMakeOutCall(1u) == S_OK);
        CHECK(pInternalCanMakeOutCall(3u) == S_OK);

        g_can_make_out_call = pInternalCanMakeOutCall;
        g_def_wnd_proc = pDefWindowProcW;
        g_reply_message = pReplyMessage;
        g_in_send_msg_ex = pInSendMessageEx;
        g_post_quit = pPostQuitMessage;
        g_send_message = pSendMessageW;

        WNDCLASSEXW wc;
        memset(&wc, 0, sizeof(wc));
        wc.cbSize = sizeof(wc);
        wc.lpfnWndProc = outcall_wnd_proc;
        wc.hInstance = GetModuleHandleW(NULL);
        wc.lpszClassName = L"ZeroOle98OutCallWnd";
        CHECK(pRegisterClassExW(&wc) != 0);

        HWND hwnd = pCreateWindowExW(
            0, wc.lpszClassName, L"zero_ole98", 0,
            0, 0, 16, 16, NULL, NULL, wc.hInstance, NULL
        );
        CHECK(hwnd != NULL);

        HANDLE th = CreateThread(NULL, 0, sender_thread, hwnd, 0, NULL);
        CHECK(th != NULL);

        MSG msg;
        while (pGetMessageW(&msg, NULL, 0, 0) > 0) {
            pDispatchMessageW(&msg);
        }

        CHECK(WaitForSingleObject(th, 5000u) == WAIT_OBJECT_0);
        CloseHandle(th);
        pDestroyWindow(hwnd);

        CHECK(g_wndproc_ran == 1);
        CHECK(g_send_result == 77);
        CHECK((g_ismex_before & (ISMEX_SEND | ISMEX_REPLIED)) == ISMEX_SEND);
        CHECK(g_hr_before_sync == RPC_E_CANTCALLOUT_ININPUTSYNCCALL);
        CHECK(g_hr_before_input == S_OK);
        CHECK((g_ismex_after & (ISMEX_SEND | ISMEX_REPLIED)) == (ISMEX_SEND | ISMEX_REPLIED));
        CHECK(g_hr_after_sync == S_OK);
    }

    pCoUninitialize();
    CHECK(g_hook_init_calls == 1 && g_hook_uninit_calls == 2);
    puts("PASS zero_ole98");
    return 0;
}
