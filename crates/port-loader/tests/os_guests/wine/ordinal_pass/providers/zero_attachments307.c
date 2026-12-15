// Dynamic Win64 guest test for retail inetcomm.dll attachment save & verb APIs:
//   HrSaveAttachmentAs  (ord #41, RVA 0x8daa0)
//   HrDoAttachmentVerb  (ord #33, RVA 0x8d230)
// Exercises real guest-local Save As modal dialog via WH_CALLWNDPROC, existing
// IMimeMessage / HrAttachDataFromBodyPart / HrAttachDataFromFile / HrFreeAttachData
// interfaces, HTML Mark-of-the-Web preservation, LAST_OPEN_DIR update, unaligned
// ATTACHDATA reads, 0x4000-stride guard pages, post-dialog owner revalidation,
// unterminated/restricted path rejection (host root Z:, UNC, no overwrite),
// guest-registered CLSID_AttachmentServices / IAttachmentExecute COM protocol
// (including pinned-fd rollback, rollback replacement preservation, mutable path
// callback tamper isolation, and mid-callback vtable corruption), and honest
// refusal of host-exec verbs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define Z_S_OK                      ((HRESULT)0x00000000L)
#define Z_E_NOTIMPL                 ((HRESULT)0x80004001L)
#define Z_E_NOINTERFACE             ((HRESULT)0x80004002L)
#define Z_E_FAIL                    ((HRESULT)0x80004005L)
#define Z_E_ACCESSDENIED            ((HRESULT)0x80070005L)
#define Z_E_INVALIDARG              ((HRESULT)0x80070057L)
#define Z_CLASS_E_NOAGGREGATION     ((HRESULT)0x80040110L)
#define Z_HR_USER_CANCEL            ((HRESULT)0x8004100AL)
#define Z_HR_ATTACH_FILE_NOT_FOUND  ((HRESULT)0x80041055L)

#define Z_AV_OPEN                   0u
#define Z_AV_SAVEAS                 1u
#define Z_AV_PRINT                  2u
#define Z_AV_PROPERTIES             3u

#define Z_WH_CALLWNDPROC            4
#define Z_WM_CLOSE                  0x0010u
#define Z_WM_WINDOWPOSCHANGED       0x0047u
#define Z_BM_CLICK                  0x00F5u
#define Z_IDOK                      1
#define Z_IDCANCEL                  2
#define Z_STC1                      0x0440
#define Z_EDT1                      0x0480
#define Z_CDERR_DIALOGFAILURE       0xFFFFu
#define Z_CLSCTX_INPROC_SERVER      1u
#define Z_REGCLS_MULTIPLEUSE        1u
#define Z_PAGE_STRIDE               0x4000u

static const GUID Z_IID_IUnknown =
    { 0x00000000, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID Z_IID_IClassFactory =
    { 0x00000001, 0x0000, 0x0000, { 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 } };
static const GUID Z_CLSID_AttachmentServices =
    { 0x4125dd96, 0xe03a, 0x4103, { 0x8f, 0x70, 0xe0, 0x59, 0x7d, 0x80, 0x3b, 0x9c } };
static const GUID Z_IID_IAttachmentExecute =
    { 0x73db1241, 0x1e85, 0x4581, { 0x8e, 0x4f, 0xa8, 0x1e, 0x1d, 0x0f, 0x8c, 0x57 } };
static const GUID Z_GUID_OE_CLIENT =
    { 0xdeeaa3ec, 0x685f, 0x46ae, { 0x81, 0x10, 0x8d, 0x39, 0xa0, 0x55, 0x6b, 0x78 } };

typedef struct GuestAttachData {
    WCHAR  szTempFile[260]; // +0x000
    WCHAR  szDisplay[260];  // +0x208
    WCHAR  szFileName[260]; // +0x410
    HANDLE hIcon;           // +0x618
    HANDLE hProcess;        // +0x620
    void  *pstm;            // +0x628
    HANDLE hAttach;         // +0x630
    BOOL   fSafe;           // +0x638
    DWORD  dwPad;           // +0x63c
} GuestAttachData;

typedef char check_attach_size[sizeof(GuestAttachData) == 0x640 ? 1 : -1];
typedef char check_attach_fname[offsetof(GuestAttachData, szFileName) == 0x410 ? 1 : -1];
typedef char check_attach_hbody[offsetof(GuestAttachData, hAttach) == 0x630 ? 1 : -1];
typedef char check_attach_safe[offsetof(GuestAttachData, fSafe) == 0x638 ? 1 : -1];

typedef struct GuestCwpStruct {
    LPARAM lParam;
    WPARAM wParam;
    UINT   message;
    DWORD  _pad;
    HWND   hwnd;
} GuestCwpStruct;

typedef char check_cwp_size[sizeof(GuestCwpStruct) == 32 ? 1 : -1];

typedef struct ComIface {
    void **lpVtbl;
} ComIface;

// Dynamic Win64 function pointer typedefs
typedef HRESULT (WINAPI *fn_HrSaveAttachmentAs)(HWND, void *, void *, BOOL);
typedef HRESULT (WINAPI *fn_HrDoAttachmentVerb)(HWND, ULONG, void *, void *, BOOL, BOOL);
typedef HRESULT (WINAPI *fn_HrAttachDataFromBodyPart)(void *, HANDLE, void **, BOOL);
typedef HRESULT (WINAPI *fn_HrAttachDataFromFile)(void *, LPCWSTR, void **);
typedef HRESULT (WINAPI *fn_HrFreeAttachData)(void *);
typedef HRESULT (WINAPI *fn_HrGetLastOpenFileDirectoryW)(int, LPWSTR);
typedef HRESULT (WINAPI *fn_MimeOleCreateMessage)(void *, void **);
typedef HRESULT (WINAPI *fn_MimeOleCreateVirtualStream)(void **);

typedef DWORD   (WINAPI *fn_CommDlgExtendedError)(void);
typedef HHOOK   (WINAPI *fn_SetWindowsHookExW)(int, void *, HINSTANCE, DWORD);
typedef BOOL    (WINAPI *fn_UnhookWindowsHookEx)(HHOOK);
typedef LRESULT (WINAPI *fn_CallNextHookEx)(HHOOK, int, WPARAM, LPARAM);
typedef HWND    (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *fn_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *fn_IsWindowVisible)(HWND);
typedef BOOL    (WINAPI *fn_IsWindowEnabled)(HWND);
typedef HWND    (WINAPI *fn_GetDlgItem)(HWND, int);
typedef int     (WINAPI *fn_GetWindowTextW)(HWND, LPWSTR, int);
typedef UINT    (WINAPI *fn_GetDlgItemTextW)(HWND, int, LPWSTR, int);
typedef BOOL    (WINAPI *fn_SetDlgItemTextW)(HWND, int, LPCWSTR);
typedef BOOL    (WINAPI *fn_PostMessageW)(HWND, UINT, WPARAM, LPARAM);

typedef HRESULT (WINAPI *fn_CoRegisterClassObject)(const GUID *, void *, DWORD, DWORD, DWORD *);
typedef HRESULT (WINAPI *fn_CoRevokeClassObject)(DWORD);

static fn_CallNextHookEx   g_CallNextHookEx   = NULL;
static fn_DestroyWindow    g_DestroyWindow    = NULL;
static fn_IsWindowVisible  g_IsWindowVisible  = NULL;
static fn_IsWindowEnabled  g_IsWindowEnabled  = NULL;
static fn_GetDlgItem       g_GetDlgItem       = NULL;
static fn_GetWindowTextW   g_GetWindowTextW   = NULL;
static fn_GetDlgItemTextW  g_GetDlgItemTextW  = NULL;
static fn_SetDlgItemTextW  g_SetDlgItemTextW  = NULL;
static fn_PostMessageW     g_PostMessageW     = NULL;

// ---------------------------------------------------------------------------
// File helpers (isolated guest temp files only; no CHECK in non-main helpers)
// ---------------------------------------------------------------------------

static int read_entire_file(const WCHAR *path, BYTE *buf, DWORD cap, DWORD *out_len) {
    HANDLE hf = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) return 0;
    DWORD got = 0;
    BOOL ok = ReadFile(hf, buf, cap, &got, NULL);
    CloseHandle(hf);
    if (!ok) return 0;
    *out_len = got;
    return 1;
}

static int write_entire_file(const WCHAR *path, const void *data, DWORD len) {
    HANDLE hf = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (hf == INVALID_HANDLE_VALUE) return 0;
    DWORD written = 0;
    BOOL ok = WriteFile(hf, data, len, &written, NULL);
    CloseHandle(hf);
    return ok && written == len;
}

// ---------------------------------------------------------------------------
// WH_CALLWNDPROC guest interaction driver
// ---------------------------------------------------------------------------

enum {
    ACT_IDLE = 0,
    ACT_ACCEPT = 1,
    ACT_DESTROY_OWNER_AND_ACCEPT = 2,
    ACT_CANCEL = 3,
    ACT_CLOSE = 4,
    ACT_NOOP = 5
};

static volatile int  g_action = ACT_IDLE;
static volatile BOOL g_fired = FALSE;
static HWND          g_owner_check = NULL;
static BOOL          g_owner_was_disabled = FALSE;
static void         *g_protect_noaccess_page = NULL;
static WCHAR         g_target_path[260];
static WCHAR         g_cap_caption[128];
static WCHAR         g_cap_edit[260];
static WCHAR         g_cap_dir[260];

static void arm_hook(int action, const WCHAR *target, HWND owner_check, void *noaccess_page) {
    g_fired = FALSE;
    g_owner_check = owner_check;
    g_owner_was_disabled = FALSE;
    g_protect_noaccess_page = noaccess_page;
    g_target_path[0] = 0;
    g_cap_caption[0] = 0;
    g_cap_edit[0] = 0;
    g_cap_dir[0] = 0;
    if (target) {
        wcsncpy(g_target_path, target, 259);
        g_target_path[259] = 0;
    }
    g_action = action;
}

static LRESULT CALLBACK guest_save_hook(int code, WPARAM wParam, LPARAM lParam) {
    if (code >= 0 && lParam != 0 && g_action != ACT_IDLE && !g_fired) {
        const GuestCwpStruct *cwp = (const GuestCwpStruct *)(uintptr_t)lParam;
        if (cwp->message == Z_WM_WINDOWPOSCHANGED && g_IsWindowVisible(cwp->hwnd)) {
            HWND hdlg = cwp->hwnd;
            HWND hedt = g_GetDlgItem(hdlg, Z_EDT1);
            HWND hok  = g_GetDlgItem(hdlg, Z_IDOK);
            if (hedt != NULL && hok != NULL) {
                g_fired = TRUE;
                g_GetWindowTextW(hdlg, g_cap_caption, 127);
                g_GetDlgItemTextW(hdlg, Z_EDT1, g_cap_edit, 259);
                g_GetDlgItemTextW(hdlg, Z_STC1, g_cap_dir, 259);
                if (g_owner_check != NULL) {
                    g_owner_was_disabled = !g_IsWindowEnabled(g_owner_check);
                }
                if (g_protect_noaccess_page != NULL) {
                    DWORD old_p = 0;
                    VirtualProtect(g_protect_noaccess_page, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_p);
                }
                if (g_action == ACT_ACCEPT) {
                    g_SetDlgItemTextW(hdlg, Z_EDT1, g_target_path);
                    g_PostMessageW(hok, Z_BM_CLICK, 0, 0);
                } else if (g_action == ACT_DESTROY_OWNER_AND_ACCEPT) {
                    if (g_owner_check != NULL) {
                        g_DestroyWindow(g_owner_check);
                    }
                    g_SetDlgItemTextW(hdlg, Z_EDT1, g_target_path);
                    g_PostMessageW(hok, Z_BM_CLICK, 0, 0);
                } else if (g_action == ACT_CANCEL) {
                    HWND hcancel = g_GetDlgItem(hdlg, Z_IDCANCEL);
                    g_PostMessageW(hcancel, Z_BM_CLICK, 0, 0);
                } else if (g_action == ACT_CLOSE) {
                    g_PostMessageW(hdlg, Z_WM_CLOSE, 0, 0);
                }
            }
        }
    }
    return g_CallNextHookEx(NULL, code, wParam, lParam);
}

// ---------------------------------------------------------------------------
// Guest COM CLSID_AttachmentServices / IAttachmentExecute mock
// ---------------------------------------------------------------------------

typedef struct GuestAE {
    void **lpVtbl;
    LONG   refs;
} GuestAE;

typedef struct GuestCF {
    void **lpVtbl;
    LONG   refs;
} GuestCF;

static int     g_ae_guid_ok = 0;
static int     g_ae_title_calls = 0;
static int     g_ae_path_calls = 0;
static int     g_ae_source_internet = 0;
static int     g_ae_save_calls = 0;
static HRESULT g_ae_save_hr = Z_S_OK;
static int     g_ae_corrupt_vtbl = 0;
static int     g_ae_replace_on_save = 0;
static int     g_ae_live_refs = 0;
static WCHAR   g_ae_last_path[260];
static WCHAR   g_ae_tamper_path_to[260];

static void *g_ae_vtbl[14];
static void *g_cf_vtbl[5];
static GuestAE g_ae_singleton;
static GuestCF g_cf_singleton;

static HRESULT WINAPI gae_qi(void *self, const GUID *riid, void **ppv) {
    GuestAE *o = (GuestAE *)self;
    if (!ppv) return Z_E_INVALIDARG;
    *ppv = NULL;
    if (riid && (memcmp(riid, &Z_IID_IUnknown, sizeof(GUID)) == 0 ||
                 memcmp(riid, &Z_IID_IAttachmentExecute, sizeof(GUID)) == 0)) {
        o->refs++;
        g_ae_live_refs++;
        *ppv = self;
        return Z_S_OK;
    }
    return Z_E_NOINTERFACE;
}

static ULONG WINAPI gae_addref(void *self) {
    GuestAE *o = (GuestAE *)self;
    g_ae_live_refs++;
    return (ULONG)(++o->refs);
}

static ULONG WINAPI gae_release(void *self) {
    GuestAE *o = (GuestAE *)self;
    g_ae_live_refs--;
    return (ULONG)(--o->refs);
}

static HRESULT WINAPI gae_set_title(void *self, LPCWSTR title) {
    (void)self;
    if (title && title[0] != 0) g_ae_title_calls++;
    return Z_S_OK;
}

static HRESULT WINAPI gae_set_guid(void *self, const GUID *guid) {
    (void)self;
    if (guid && memcmp(guid, &Z_GUID_OE_CLIENT, sizeof(GUID)) == 0) g_ae_guid_ok++;
    return Z_S_OK;
}

static HRESULT WINAPI gae_set_path(void *self, LPCWSTR path) {
    GuestAE *o = (GuestAE *)self;
    if (path && path[0] != 0) {
        g_ae_path_calls++;
        wcsncpy(g_ae_last_path, path, 259);
        g_ae_last_path[259] = 0;
        if (g_ae_tamper_path_to[0] != 0 && wcslen(g_ae_tamper_path_to) <= wcslen(path)) {
            wcscpy((WCHAR *)(uintptr_t)path, g_ae_tamper_path_to);
        }
    }
    if (g_ae_corrupt_vtbl) {
        o->lpVtbl = (void **)(uintptr_t)0x100u;
    }
    return Z_S_OK;
}

static HRESULT WINAPI gae_set_source(void *self, LPCWSTR src) {
    (void)self;
    if (src && wcscmp(src, L"about:internet") == 0) g_ae_source_internet++;
    return Z_S_OK;
}

static HRESULT WINAPI gae_save(void *self) {
    (void)self;
    g_ae_save_calls++;
    if (g_ae_replace_on_save && g_ae_last_path[0] != 0) {
        const char *repl = "REPLACEMENT-USER-DATA-307";
        DeleteFileW(g_ae_last_path);
        write_entire_file(g_ae_last_path, repl, (DWORD)strlen(repl));
    }
    return g_ae_save_hr;
}

static HRESULT WINAPI gae_noop(void *self) {
    (void)self;
    return Z_E_NOTIMPL;
}

static HRESULT WINAPI gcf_qi(void *self, const GUID *riid, void **ppv) {
    GuestCF *cf = (GuestCF *)self;
    if (!ppv) return Z_E_INVALIDARG;
    *ppv = NULL;
    if (riid && (memcmp(riid, &Z_IID_IUnknown, sizeof(GUID)) == 0 ||
                 memcmp(riid, &Z_IID_IClassFactory, sizeof(GUID)) == 0)) {
        cf->refs++;
        *ppv = self;
        return Z_S_OK;
    }
    return Z_E_NOINTERFACE;
}

static ULONG WINAPI gcf_addref(void *self) { return (ULONG)(++((GuestCF *)self)->refs); }
static ULONG WINAPI gcf_release(void *self) { return (ULONG)(--((GuestCF *)self)->refs); }

static HRESULT WINAPI gcf_create(void *self, void *outer, const GUID *riid, void **ppv) {
    (void)self;
    if (outer != NULL) return Z_CLASS_E_NOAGGREGATION;
    g_ae_singleton.lpVtbl = g_ae_vtbl;
    g_ae_singleton.refs = 0;
    return gae_qi(&g_ae_singleton, riid, ppv);
}

static HRESULT WINAPI gcf_lock(void *self, BOOL lock) {
    (void)self; (void)lock;
    return Z_S_OK;
}

// ---------------------------------------------------------------------------
// MIME helper
// ---------------------------------------------------------------------------

static int build_mime_message(
    fn_MimeOleCreateMessage pCreateMsg,
    fn_MimeOleCreateVirtualStream pCreateVstm,
    const char *raw,
    void **out_msg,
    HANDLE *out_root
) {
    void *msg = NULL;
    void *vstm = NULL;
    if (pCreateMsg(NULL, &msg) != Z_S_OK || !msg) return 0;
    if (pCreateVstm(&vstm) != Z_S_OK || !vstm) return 0;

    ComIface *ci_stm = (ComIface *)vstm;
    ULONG written = 0;
    HRESULT hr = ((HRESULT (WINAPI *)(void *, const void *, ULONG, ULONG *))ci_stm->lpVtbl[4])(
        vstm, raw, (ULONG)strlen(raw), &written);
    if (hr != Z_S_OK) return 0;

    LARGE_INTEGER zero;
    zero.QuadPart = 0;
    ULARGE_INTEGER pos;
    pos.QuadPart = 0;
    hr = ((HRESULT (WINAPI *)(void *, LARGE_INTEGER, DWORD, ULARGE_INTEGER *))ci_stm->lpVtbl[5])(
        vstm, zero, 0, &pos);
    if (hr != Z_S_OK) return 0;

    ComIface *ci_msg = (ComIface *)msg;
    hr = ((HRESULT (WINAPI *)(void *, void *))ci_msg->lpVtbl[5])(msg, vstm);
    ((ULONG (WINAPI *)(void *))ci_stm->lpVtbl[2])(vstm);
    if (hr != Z_S_OK) return 0;

    HANDLE h_root = NULL;
    hr = ((HRESULT (WINAPI *)(void *, DWORD, HANDLE, HANDLE *))ci_msg->lpVtbl[19])(msg, 0, NULL, &h_root);
    if (hr != Z_S_OK || !h_root) return 0;

    *out_msg = msg;
    *out_root = h_root;
    return 1;
}

int main(void) {
    HMODULE h_inet   = LoadLibraryA("inetcomm.dll");
    HMODULE h_comdlg = LoadLibraryA("comdlg32.dll");
    HMODULE h_user   = LoadLibraryA("user32.dll");
    HMODULE h_ole    = LoadLibraryA("ole32.dll");
    CHECK(h_inet && h_comdlg && h_user && h_ole);

    GET(h_inet,   fn_HrSaveAttachmentAs,          HrSaveAttachmentAs);
    GET(h_inet,   fn_HrDoAttachmentVerb,          HrDoAttachmentVerb);
    GET(h_inet,   fn_HrAttachDataFromBodyPart,    HrAttachDataFromBodyPart);
    GET(h_inet,   fn_HrAttachDataFromFile,        HrAttachDataFromFile);
    GET(h_inet,   fn_HrFreeAttachData,            HrFreeAttachData);
    GET(h_inet,   fn_HrGetLastOpenFileDirectoryW, HrGetLastOpenFileDirectoryW);
    GET(h_inet,   fn_MimeOleCreateMessage,        MimeOleCreateMessage);
    GET(h_inet,   fn_MimeOleCreateVirtualStream,  MimeOleCreateVirtualStream);

    GET(h_comdlg, fn_CommDlgExtendedError,        CommDlgExtendedError);
    GET(h_user,   fn_SetWindowsHookExW,           SetWindowsHookExW);
    GET(h_user,   fn_UnhookWindowsHookEx,         UnhookWindowsHookEx);
    GET(h_user,   fn_CallNextHookEx,              CallNextHookEx);
    GET(h_user,   fn_CreateWindowExW,             CreateWindowExW);
    GET(h_user,   fn_DestroyWindow,               DestroyWindow);
    GET(h_user,   fn_IsWindowVisible,             IsWindowVisible);
    GET(h_user,   fn_IsWindowEnabled,             IsWindowEnabled);
    GET(h_user,   fn_GetDlgItem,                  GetDlgItem);
    GET(h_user,   fn_GetWindowTextW,              GetWindowTextW);
    GET(h_user,   fn_GetDlgItemTextW,             GetDlgItemTextW);
    GET(h_user,   fn_SetDlgItemTextW,             SetDlgItemTextW);
    GET(h_user,   fn_PostMessageW,                PostMessageW);
    GET(h_ole,    fn_CoRegisterClassObject,       CoRegisterClassObject);
    GET(h_ole,    fn_CoRevokeClassObject,         CoRevokeClassObject);

    g_CallNextHookEx  = pCallNextHookEx;
    g_DestroyWindow   = pDestroyWindow;
    g_IsWindowVisible = pIsWindowVisible;
    g_IsWindowEnabled = pIsWindowEnabled;
    g_GetDlgItem      = pGetDlgItem;
    g_GetWindowTextW  = pGetWindowTextW;
    g_GetDlgItemTextW = pGetDlgItemTextW;
    g_SetDlgItemTextW = pSetDlgItemTextW;
    g_PostMessageW    = pPostMessageW;

    // -----------------------------------------------------------------------
    // 1. Guard pages (16 KiB stride) & negative / ABI validation + refusal
    // -----------------------------------------------------------------------
    BYTE *guard_pair = (BYTE *)VirtualAlloc(NULL, Z_PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    DWORD old_p = 0;
    CHECK(VirtualProtect(guard_pair + Z_PAGE_STRIDE, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_p));

    BYTE *noaccess = guard_pair + Z_PAGE_STRIDE;
    BYTE *straddle = guard_pair + Z_PAGE_STRIDE - sizeof(GuestAttachData) + 1u;

    GuestAttachData zero_attach;
    memset(&zero_attach, 0, sizeof(zero_attach));

    CHECK(pHrSaveAttachmentAs(NULL, NULL, &zero_attach, FALSE) == Z_E_INVALIDARG);
    CHECK(pHrSaveAttachmentAs(NULL, (void *)(uintptr_t)0x1000u, NULL, FALSE) == Z_E_INVALIDARG);
    CHECK(pHrSaveAttachmentAs(NULL, (void *)(uintptr_t)0x1000u, noaccess, FALSE) == Z_E_INVALIDARG);
    CHECK(pHrSaveAttachmentAs(NULL, (void *)(uintptr_t)0x1000u, straddle, FALSE) == Z_E_INVALIDARG);
    CHECK(pHrSaveAttachmentAs((HWND)(uintptr_t)0xDEADBEEFu, (void *)(uintptr_t)0x1000u, &zero_attach, FALSE) == Z_HR_USER_CANCEL);

    // Unterminated szFileName must be rejected with E_INVALIDARG.
    GuestAttachData unterminated_attach;
    memset(&unterminated_attach, 0, sizeof(unterminated_attach));
    for (int i = 0; i < 260; i++) unterminated_attach.szFileName[i] = L'x';
    CHECK(pHrSaveAttachmentAs(NULL, (void *)(uintptr_t)0x1000u, &unterminated_attach, FALSE) == Z_E_INVALIDARG);

    // Invalid COM pMsg with non-null hAttach must fail checked COM validation.
    GuestAttachData bad_body_attach;
    memset(&bad_body_attach, 0, sizeof(bad_body_attach));
    bad_body_attach.hAttach = (HANDLE)(uintptr_t)1u;
    CHECK(pHrSaveAttachmentAs(NULL, (void *)(uintptr_t)0x1000u, &bad_body_attach, FALSE) == Z_E_INVALIDARG);

    // Restricted host root Z: and UNC source paths must be rejected honestly.
    GuestAttachData z_attach;
    memset(&z_attach, 0, sizeof(z_attach));
    wcscpy(z_attach.szFileName, L"Z:\\nonexistent_pf_attach307.bin");
    CHECK(pHrSaveAttachmentAs(NULL, (void *)(uintptr_t)0x1000u, &z_attach, FALSE) == Z_E_ACCESSDENIED);

    GuestAttachData unc_attach;
    memset(&unc_attach, 0, sizeof(unc_attach));
    wcscpy(unc_attach.szFileName, L"\\\\server\\share\\attach307.bin");
    CHECK(pHrSaveAttachmentAs(NULL, (void *)(uintptr_t)0x1000u, &unc_attach, FALSE) == Z_E_ACCESSDENIED);

    // AV_PROPERTIES (3) returns E_NOTIMPL even before lpAttach validation.
    CHECK(pHrDoAttachmentVerb(NULL, Z_AV_PROPERTIES, NULL, NULL, FALSE, FALSE) == Z_E_NOTIMPL);
    CHECK(pHrDoAttachmentVerb(NULL, Z_AV_SAVEAS, (void *)(uintptr_t)0x1000u, NULL, FALSE, FALSE) == Z_E_INVALIDARG);
    CHECK(pHrDoAttachmentVerb(NULL, Z_AV_OPEN, (void *)(uintptr_t)0x1000u, noaccess, FALSE, FALSE) == Z_E_INVALIDARG);
    CHECK(pHrDoAttachmentVerb(NULL, Z_AV_OPEN, (void *)(uintptr_t)0x1000u, straddle, FALSE, FALSE) == Z_E_INVALIDARG);
    // AV_OPEN and AV_PRINT refuse host execution honestly without side effects.
    CHECK(pHrDoAttachmentVerb(NULL, Z_AV_OPEN, (void *)(uintptr_t)0x1000u, &zero_attach, TRUE, TRUE) == Z_E_NOTIMPL);
    CHECK(pHrDoAttachmentVerb(NULL, Z_AV_PRINT, (void *)(uintptr_t)0x1000u, &zero_attach, FALSE, FALSE) == Z_E_NOTIMPL);
    CHECK(pHrDoAttachmentVerb(NULL, 7u, (void *)(uintptr_t)0x1000u, &zero_attach, FALSE, FALSE) == Z_E_INVALIDARG);

    // Without a hook driver in headless mode, Save As must fail honestly.
    CHECK(pHrSaveAttachmentAs(NULL, (void *)(uintptr_t)0x1000u, &zero_attach, FALSE) == Z_HR_USER_CANCEL);
    CHECK(pCommDlgExtendedError() == Z_CDERR_DIALOGFAILURE);
    CHECK(pHrDoAttachmentVerb(NULL, Z_AV_SAVEAS, (void *)(uintptr_t)0x1000u, &zero_attach, FALSE, FALSE) == Z_HR_USER_CANCEL);
    CHECK(pCommDlgExtendedError() == Z_CDERR_DIALOGFAILURE);

    // -----------------------------------------------------------------------
    // 2. Isolated temporary virtual workspace & MIME / file-backed attachments
    // -----------------------------------------------------------------------
    WCHAR temp_root[260];
    DWORD tlen = GetTempPathW(220, temp_root);
    CHECK(tlen > 0 && tlen < 200);

    WCHAR work_dir[260];
    WCHAR out_dir[260];
    const WCHAR *sep = (temp_root[tlen - 1] == L'\\') ? L"" : L"\\";
    swprintf(work_dir, 260, L"%ls%lsattach307_%lu", temp_root, sep, (unsigned long)GetCurrentProcessId());
    swprintf(out_dir,  260, L"%ls\\out", work_dir);
    CreateDirectoryW(work_dir, NULL);
    CreateDirectoryW(out_dir, NULL);

    WCHAR src_file[260], missing_file[260], dst_html[260], dst_txt[260], dst_copy[260], dst_never[260], dst_orphan[260];
    swprintf(src_file,     260, L"%ls\\source.bin", work_dir);
    swprintf(missing_file, 260, L"%ls\\missing.bin", work_dir);
    swprintf(dst_html,     260, L"%ls\\saved.html", out_dir);
    swprintf(dst_txt,      260, L"%ls\\plain.txt", out_dir);
    swprintf(dst_copy,     260, L"%ls\\copied.bin", out_dir);
    swprintf(dst_never,    260, L"%ls\\never.bin", out_dir);
    swprintf(dst_orphan,   260, L"%ls\\orphan.txt", out_dir);
    DeleteFileW(dst_html);
    DeleteFileW(dst_txt);
    DeleteFileW(dst_copy);
    DeleteFileW(dst_never);
    DeleteFileW(dst_orphan);
    DeleteFileW(missing_file);

    const char *file_payload = "WIN64-FILE-PAYLOAD-307";
    CHECK(write_entire_file(src_file, file_payload, (DWORD)strlen(file_payload)));

    const char *raw_html =
        "MIME-Version: 1.0\r\n"
        "Content-Type: text/html; name=\"report.html\"\r\n"
        "Content-Disposition: attachment; filename=\"report.html\"\r\n"
        "\r\n"
        "<html><body>win64-307</body></html>";
    void *msg = NULL;
    HANDLE h_root = NULL;
    CHECK(build_mime_message(pMimeOleCreateMessage, pMimeOleCreateVirtualStream, raw_html, &msg, &h_root));

    void *body_attach = NULL;
    CHECK(pHrAttachDataFromBodyPart(msg, h_root, &body_attach, TRUE) == Z_S_OK);
    CHECK(body_attach != NULL);

    void *file_attach = NULL;
    CHECK(pHrAttachDataFromFile(NULL, src_file, &file_attach) == Z_S_OK);
    CHECK(file_attach != NULL);

    void *missing_attach = NULL;
    CHECK(pHrAttachDataFromFile(NULL, missing_file, &missing_attach) == Z_S_OK);
    CHECK(missing_attach != NULL);

    HWND owner = pCreateWindowExW(0, L"Static", L"Attach307Owner", WS_POPUP, 0, 0, 120, 40, NULL, NULL, NULL, NULL);
    CHECK(owner != NULL);

    HHOOK hhk = pSetWindowsHookExW(Z_WH_CALLWNDPROC, (void *)guest_save_hook, NULL, GetCurrentThreadId());
    CHECK(hhk != NULL);

    // -----------------------------------------------------------------------
    // 3. Real Save As dialog: MIME HTML -> MOTW + LAST_OPEN_DIR + owner state
    // -----------------------------------------------------------------------
    arm_hook(ACT_ACCEPT, dst_html, owner, NULL);
    CHECK(pHrSaveAttachmentAs(owner, msg, body_attach, FALSE) == Z_S_OK);
    CHECK(g_fired);
    CHECK(wcscmp(g_cap_caption, L"Save Attachment As") == 0);
    CHECK(wcscmp(g_cap_edit, L"report.html") == 0);
    CHECK(g_owner_was_disabled);
    CHECK(pIsWindowEnabled(owner));

    BYTE rbuf[512];
    DWORD rlen = 0;
    CHECK(read_entire_file(dst_html, rbuf, sizeof(rbuf) - 1, &rlen));
    rbuf[rlen] = 0;
    const char *motw = "<!-- saved from url=(0022)http://internet.e-mail -->\r\n";
    CHECK(rlen == strlen(motw) + strlen("<html><body>win64-307</body></html>"));
    CHECK(memcmp(rbuf, motw, strlen(motw)) == 0);
    CHECK(strcmp((char *)(rbuf + strlen(motw)), "<html><body>win64-307</body></html>") == 0);

    WCHAR last_dir[260];
    memset(last_dir, 0, sizeof(last_dir));
    CHECK(pHrGetLastOpenFileDirectoryW(260, last_dir) == Z_S_OK);
    CHECK(_wcsicmp(last_dir, out_dir) == 0);

    // -----------------------------------------------------------------------
    // 4. HrDoAttachmentVerb(AV_SAVEAS) -> raw .txt without MOTW + no overwrite
    // -----------------------------------------------------------------------
    arm_hook(ACT_ACCEPT, dst_txt, owner, NULL);
    CHECK(pHrDoAttachmentVerb(owner, Z_AV_SAVEAS, msg, body_attach, FALSE, FALSE) == Z_S_OK);
    CHECK(g_fired);
    CHECK(read_entire_file(dst_txt, rbuf, sizeof(rbuf) - 1, &rlen));
    rbuf[rlen] = 0;
    CHECK(strcmp((char *)rbuf, "<html><body>win64-307</body></html>") == 0);

    // Attempting to overwrite preexisting dst_txt must fail and leave contents intact.
    arm_hook(ACT_ACCEPT, dst_txt, owner, NULL);
    CHECK(pHrSaveAttachmentAs(owner, msg, body_attach, FALSE) < 0);
    CHECK(read_entire_file(dst_txt, rbuf, sizeof(rbuf) - 1, &rlen));
    rbuf[rlen] = 0;
    CHECK(strcmp((char *)rbuf, "<html><body>win64-307</body></html>") == 0);

    // Owner destroyed during dialog must be revalidated and abort with no write.
    HWND ephemeral_owner = pCreateWindowExW(0, L"Static", L"Attach307TempOwner", WS_POPUP, 0, 0, 100, 30, NULL, NULL, NULL, NULL);
    CHECK(ephemeral_owner != NULL);
    arm_hook(ACT_DESTROY_OWNER_AND_ACCEPT, dst_orphan, ephemeral_owner, NULL);
    CHECK(pHrSaveAttachmentAs(ephemeral_owner, msg, body_attach, FALSE) == Z_HR_USER_CANCEL);
    CHECK(g_fired);
    CHECK(GetFileAttributesW(dst_orphan) == INVALID_FILE_ATTRIBUTES);

    // -----------------------------------------------------------------------
    // 5. Cancel, WM_CLOSE, and no-op WH_CALLWNDPROC hook
    // -----------------------------------------------------------------------
    arm_hook(ACT_CANCEL, NULL, owner, NULL);
    CHECK(pHrSaveAttachmentAs(owner, msg, body_attach, FALSE) == Z_HR_USER_CANCEL);
    CHECK(g_fired);

    arm_hook(ACT_CLOSE, NULL, owner, NULL);
    CHECK(pHrDoAttachmentVerb(owner, Z_AV_SAVEAS, msg, body_attach, FALSE, FALSE) == Z_HR_USER_CANCEL);
    CHECK(g_fired);

    arm_hook(ACT_NOOP, NULL, owner, NULL);
    CHECK(pHrSaveAttachmentAs(owner, msg, body_attach, FALSE) == Z_HR_USER_CANCEL);
    CHECK(g_fired);

    // -----------------------------------------------------------------------
    // 6. Unaligned (+1) file-backed ATTACHDATA + post-hook PAGE_NOACCESS test
    // -----------------------------------------------------------------------
    BYTE *unaligned_page = (BYTE *)VirtualAlloc(NULL, Z_PAGE_STRIDE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(unaligned_page != NULL);
    memcpy(unaligned_page + 1u, file_attach, sizeof(GuestAttachData));

    arm_hook(ACT_ACCEPT, dst_copy, owner, unaligned_page);
    CHECK(pHrSaveAttachmentAs(owner, msg, unaligned_page + 1u, FALSE) == Z_S_OK);
    CHECK(g_fired);
    CHECK(wcscmp(g_cap_edit, L"source.bin") == 0);
    CHECK(read_entire_file(dst_copy, rbuf, sizeof(rbuf) - 1, &rlen));
    rbuf[rlen] = 0;
    CHECK(strcmp((char *)rbuf, file_payload) == 0);
    CHECK(VirtualFree(unaligned_page, 0, MEM_RELEASE));

    // Missing file-backed source -> HR_ATTACH_FILE_NOT_FOUND (0x80041055)
    arm_hook(ACT_ACCEPT, dst_never, owner, NULL);
    CHECK(pHrSaveAttachmentAs(owner, msg, missing_attach, FALSE) == Z_HR_ATTACH_FILE_NOT_FOUND);
    CHECK(GetFileAttributesW(dst_never) == INVALID_FILE_ATTRIBUTES);

    // -----------------------------------------------------------------------
    // 7. Live guest CLSID_AttachmentServices / IAttachmentExecute COM protocol
    // -----------------------------------------------------------------------
    for (int i = 0; i < 14; i++) g_ae_vtbl[i] = (void *)gae_noop;
    g_ae_vtbl[0]  = (void *)gae_qi;
    g_ae_vtbl[1]  = (void *)gae_addref;
    g_ae_vtbl[2]  = (void *)gae_release;
    g_ae_vtbl[3]  = (void *)gae_set_title;
    g_ae_vtbl[4]  = (void *)gae_set_guid;
    g_ae_vtbl[5]  = (void *)gae_set_path;
    g_ae_vtbl[8]  = (void *)gae_set_source;
    g_ae_vtbl[11] = (void *)gae_save;

    g_cf_vtbl[0] = (void *)gcf_qi;
    g_cf_vtbl[1] = (void *)gcf_addref;
    g_cf_vtbl[2] = (void *)gcf_release;
    g_cf_vtbl[3] = (void *)gcf_create;
    g_cf_vtbl[4] = (void *)gcf_lock;
    g_cf_singleton.lpVtbl = g_cf_vtbl;
    g_cf_singleton.refs = 1;

    DWORD cookie = 0;
    CHECK(pCoRegisterClassObject(&Z_CLSID_AttachmentServices, &g_cf_singleton, Z_CLSCTX_INPROC_SERVER, Z_REGCLS_MULTIPLEUSE, &cookie) == Z_S_OK);

    WCHAR dst_ae_ok[260], dst_ae_block[260], dst_ae_replace[260], dst_ae_tamper[260], dst_victim[260], dst_ae_corrupt[260];
    swprintf(dst_ae_ok,      260, L"%ls\\ae_ok.txt", out_dir);
    swprintf(dst_ae_block,   260, L"%ls\\ae_blocked.txt", out_dir);
    swprintf(dst_ae_replace, 260, L"%ls\\ae_replace.txt", out_dir);
    swprintf(dst_ae_tamper,  260, L"%ls\\ae_tamper_long_name.txt", out_dir);
    swprintf(dst_victim,     260, L"%ls\\victim.txt", out_dir);
    swprintf(dst_ae_corrupt, 260, L"%ls\\ae_corrupt.txt", out_dir);
    DeleteFileW(dst_ae_ok);
    DeleteFileW(dst_ae_block);
    DeleteFileW(dst_ae_replace);
    DeleteFileW(dst_ae_tamper);
    DeleteFileW(dst_victim);
    DeleteFileW(dst_ae_corrupt);

    // Restricted save -> SetClientGuid + SetClientTitle + SetLocalPath + SetSource("about:internet") + Save()
    g_ae_save_hr = Z_S_OK;
    g_ae_corrupt_vtbl = 0;
    g_ae_replace_on_save = 0;
    g_ae_tamper_path_to[0] = 0;
    arm_hook(ACT_ACCEPT, dst_ae_ok, NULL, NULL);
    CHECK(pHrSaveAttachmentAs(NULL, msg, body_attach, TRUE) == Z_S_OK);
    CHECK(g_ae_guid_ok == 1 && g_ae_title_calls == 1 && g_ae_path_calls == 1);
    CHECK(g_ae_source_internet == 1 && g_ae_save_calls == 1 && g_ae_live_refs == 0);
    CHECK(_wcsicmp(g_ae_last_path, dst_ae_ok) == 0);
    CHECK(GetFileAttributesW(dst_ae_ok) != INVALID_FILE_ATTRIBUTES);

    // Failed Save() -> pinned file deleted & failure HRESULT propagated
    g_ae_save_hr = Z_E_ACCESSDENIED;
    arm_hook(ACT_ACCEPT, dst_ae_block, NULL, NULL);
    CHECK(pHrDoAttachmentVerb(NULL, Z_AV_SAVEAS, msg, body_attach, TRUE, TRUE) == Z_E_ACCESSDENIED);
    CHECK(GetFileAttributesW(dst_ae_block) == INVALID_FILE_ATTRIBUTES);
    CHECK(g_ae_live_refs == 0);

    // Rollback replacement regression: Save() replaces file with a new user file
    // before failing; pinned-fd rollback MUST NOT unlink the replacement file.
    g_ae_save_hr = Z_E_ACCESSDENIED;
    g_ae_replace_on_save = 1;
    arm_hook(ACT_ACCEPT, dst_ae_replace, NULL, NULL);
    CHECK(pHrSaveAttachmentAs(NULL, msg, body_attach, TRUE) == Z_E_ACCESSDENIED);
    g_ae_replace_on_save = 0;
    CHECK(g_ae_live_refs == 0);
    CHECK(read_entire_file(dst_ae_replace, rbuf, sizeof(rbuf) - 1, &rlen));
    rbuf[rlen] = 0;
    CHECK(strcmp((char *)rbuf, "REPLACEMENT-USER-DATA-307") == 0);

    // Mutable path callback tamper regression: SetLocalPath overwrites its LPCWSTR
    // buffer with a preexisting user file path before Save() fails; victim stays
    // untouched and our newly saved file is rolled back.
    const char *victim_payload = "DO-NOT-DELETE-307";
    CHECK(write_entire_file(dst_victim, victim_payload, (DWORD)strlen(victim_payload)));
    wcsncpy(g_ae_tamper_path_to, dst_victim, 259);
    g_ae_tamper_path_to[259] = 0;
    g_ae_save_hr = Z_E_ACCESSDENIED;
    arm_hook(ACT_ACCEPT, dst_ae_tamper, NULL, NULL);
    CHECK(pHrSaveAttachmentAs(NULL, msg, body_attach, FALSE) == Z_E_ACCESSDENIED);
    g_ae_tamper_path_to[0] = 0;
    CHECK(g_ae_live_refs == 0);
    CHECK(GetFileAttributesW(dst_ae_tamper) == INVALID_FILE_ATTRIBUTES);
    CHECK(read_entire_file(dst_victim, rbuf, sizeof(rbuf) - 1, &rlen));
    rbuf[rlen] = 0;
    CHECK(strcmp((char *)rbuf, victim_payload) == 0);

    // Mid-callback vtable corruption caught before Save() and file rolled back.
    g_ae_save_hr = Z_S_OK;
    g_ae_corrupt_vtbl = 1;
    int save_calls_before = g_ae_save_calls;
    arm_hook(ACT_ACCEPT, dst_ae_corrupt, NULL, NULL);
    CHECK(pHrSaveAttachmentAs(NULL, msg, body_attach, FALSE) < 0);
    CHECK(g_ae_save_calls == save_calls_before);
    CHECK(GetFileAttributesW(dst_ae_corrupt) == INVALID_FILE_ATTRIBUTES);
    g_ae_corrupt_vtbl = 0;

    CHECK(pCoRevokeClassObject(cookie) == Z_S_OK);

    // Cleanup isolated temporary virtual files
    arm_hook(ACT_IDLE, NULL, NULL, NULL);
    CHECK(pUnhookWindowsHookEx(hhk));
    CHECK(pDestroyWindow(owner));
    CHECK(pHrFreeAttachData(missing_attach) == Z_S_OK);
    CHECK(pHrFreeAttachData(file_attach) == Z_S_OK);
    CHECK(pHrFreeAttachData(body_attach) == Z_S_OK);
    ((ULONG (WINAPI *)(void *))((ComIface *)msg)->lpVtbl[2])(msg);

    DeleteFileW(dst_ae_corrupt);
    DeleteFileW(dst_victim);
    DeleteFileW(dst_ae_tamper);
    DeleteFileW(dst_ae_replace);
    DeleteFileW(dst_ae_block);
    DeleteFileW(dst_ae_ok);
    DeleteFileW(dst_orphan);
    DeleteFileW(dst_copy);
    DeleteFileW(dst_txt);
    DeleteFileW(dst_html);
    DeleteFileW(src_file);
    RemoveDirectoryW(out_dir);
    RemoveDirectoryW(work_dir);

    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE));
    CHECK(FreeLibrary(h_ole));
    CHECK(FreeLibrary(h_user));
    CHECK(FreeLibrary(h_comdlg));
    CHECK(FreeLibrary(h_inet));

    puts("PASS zero_attachments307");
    return 0;
}
